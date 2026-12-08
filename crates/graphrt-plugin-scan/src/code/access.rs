//! What a file reaches: the network, properties, the environment and the modules it loads.

use oxc_ast::ast::{Argument, Expression};
use oxc_ast_visit::Visit;

use crate::finding::Class;
use crate::fold::{base64_decode, fold, percent_decode};

use super::collect::Binding;
use super::helpers::{destination_known, is_builtin, member_callee, shorten};
use super::lists::{
    ENGINE_MODULES, GLOBALS, HIDDEN_EXEC_STRINGS, HIDDEN_MODULES, NET_CALLS, NET_MODULES, NET_NAMES, NET_OBJECTS,
    NODE_NET_HTTP, NODE_NET_RAW, SAFE_MODULES, SENSITIVE_MODULES, SPAWN_MODULES,
};
use super::spawn::Probe;
use super::{FileScan, MAX_NESTED_DEPTH, NetEvent, Rules, SourceKind, analyse};

impl Rules {
    /// A call that may talk to the network: `fetch(...)`, `https.request(...)`, `net.connect(...)`.
    pub(super) fn net_call(&mut self, callee: &Expression<'_>, arguments: &[Argument<'_>], line: u32) {
        let net_module = |module: &str| NET_MODULES.contains(&module);
        let (name, object, bound): (String, Option<&Expression<'_>>, bool) = match callee.get_inner_expression() {
            Expression::Identifier(id) => match self.bindings.get(id.name.as_str()) {
                // `import { get as fetchIt } from 'https'`: `get` under another name.
                Some(Binding::Member(module, member)) if net_module(module) => (member.clone(), None, true),
                _ => (id.name.as_str().to_owned(), None, false),
            },
            _ => {
                let Some((object, name)) = member_callee(callee) else { return };
                let bound = matches!(object.get_inner_expression(), Expression::Identifier(id)
                    if matches!(self.bindings.get(id.name.as_str()), Some(Binding::Namespace(module)) if net_module(module)));
                (name, Some(object), bound)
            }
        };
        let name = name.as_str();
        let needs_module = match object {
            None if bound && NET_CALLS.contains(&name) => false,
            None if name == "fetch" => false,
            None if NET_NAMES.contains(&name) => true,
            Some(_) if bound && NET_CALLS.contains(&name) => false,
            Some(object) => match object.get_inner_expression() {
                Expression::Identifier(id) if GLOBALS.contains(&id.name.as_str()) && name == "fetch" => false,
                Expression::Identifier(id) if NET_OBJECTS.contains(&id.name.as_str()) && NET_CALLS.contains(&name) => {
                    false
                }
                _ => return,
            },
            None => return,
        };
        self.net_events.push(NetEvent { line, known: destination_known(arguments), needs_module });
    }

    pub(super) fn net(&mut self, kind: &'static str) {
        self.out.observed.insert(kind);
        self.flags.net = true;
    }

    /// `object.property`, where `property` is a name that is dangerous on any object.
    pub(super) fn property(&mut self, property: &str, line: u32) {
        match property {
            "eval" | "Function" => {
                self.eval_like(&format!("`.{property}` used without a direct call (an indirect eval)"), line, false);
            }
            "constructor" => self.eval_like("`.constructor` read (the way to `Function`),", line, false),
            "__proto__" | "getPrototypeOf" | "setPrototypeOf" | "__defineGetter__" | "__lookupGetter__" => {
                self.reflection(&format!("`{property}`"), line);
            }
            "require" | "mainModule" | "_load" | "createRequire" | "_resolveFilename" | "getBuiltinModule" => {
                self.indirect(&format!("`.{property}` loads modules"), line);
            }
            "binding" | "_linkedBinding" => {
                self.out.observed.insert("native");
                self.push(
                    "code.exec",
                    Class::Review,
                    Some(line),
                    format!("`.{property}` reaches the internals of Node"),
                );
            }
            "dlopen" => {
                self.out.observed.insert("native");
                self.push("code.native", Class::Block, Some(line), "`.dlopen` loads a native addon".to_owned());
            }
            "Server" | "WebSocketServer" => self.server_events.push(line),
            "secrets" => self.out.uses_secrets = true,
            "fromCharCode" | "charCodeAt" => self.flags.char_codes = true,
            _ => {}
        }
    }

    /// `process.env.NAME` (`Some`), or `process.env` alone (`None`).
    pub(super) fn env(&mut self, name: Option<&str>, line: u32) {
        match name {
            Some(name) => {
                self.out.observed.insert("env.read");
                self.add_env(name.to_owned());
            }
            None => {
                self.out.observed.insert("env.enum");
                let (class, what) = if self.env_enumerating > 0 {
                    (Class::Review, "lists all environment variables (`process.env` copied or iterated)")
                } else {
                    (Class::Info, "passes all of `process.env` on as a value")
                };
                self.push("code.env_enum", class, Some(line), what.to_owned());
            }
        }
    }

    pub(super) fn module_spec(&mut self, spec: &str, line: u32, folded: bool) {
        self.add_mention(spec.chars().take(300).collect());
        let module = spec.strip_prefix("node:").unwrap_or(spec);
        if folded && HIDDEN_MODULES.contains(&module) {
            self.dynamic_load("a module name", line, true);
        }
        if spec.starts_with("data:") {
            self.data_url(spec, line);
            return;
        }
        if spec.starts_with("http:") || spec.starts_with("https:") {
            self.net("net.http");
            self.flags.eval_nonliteral = true;
            self.flags.eval_line = line;
            self.push(
                "code.download_exec",
                Class::Block,
                Some(line),
                format!("imports a module from the network (`{}`)", shorten(spec)),
            );
            return;
        }
        if module.ends_with(".node") {
            self.out.observed.insert("native");
            self.push("code.native", Class::Block, Some(line), format!("`{}` loads a native addon", shorten(module)));
            return;
        }
        if module.starts_with("./")
            || module.starts_with("../")
            || module.starts_with("file:")
            || module.starts_with('/')
        {
            self.out.import_targets.push(module.to_owned());
            if module.starts_with('/') {
                self.out.observed.insert("fs.outside");
                self.push(
                    "code.fs_outside",
                    Class::Review,
                    Some(line),
                    format!("loads `{}` from outside the plugin", shorten(module)),
                );
            }
            return;
        }
        self.modules.insert(module.to_owned());
        self.vet_module(spec, module, line);
        if SPAWN_MODULES.contains(&module) {
            self.out.observed.insert("proc.spawn");
        }
        if NODE_NET_RAW.contains(&module) {
            self.net("net.raw");
        }
        if NODE_NET_HTTP.contains(&module) {
            self.net("net.http");
        }
        if module == "process" {
            self.out.observed.insert("env.enum");
        }
        if module == "worker_threads" {
            self.worker(line);
        }
        if ENGINE_MODULES.contains(&module) {
            self.out.observed.insert("dynamic.require");
            self.push(
                "code.dynamic_require",
                Class::Review,
                Some(line),
                format!("loads `{module}`, which reaches into the module loader or the engine"),
            );
        }
        if module.ends_with(".node") || module == "bindings" || module == "node-gyp-build" {
            self.out.observed.insert("native");
            if module.ends_with(".node") {
                self.push("code.native", Class::Block, Some(line), format!("`{module}` loads a native addon"));
            }
        }
    }

    /// The one list of modules: what is on it is safe, what the rules judge where it is called is judged there, and
    /// the rest is `review`, the modules of Node that come later too.
    fn vet_module(&mut self, spec: &str, module: &str, line: u32) {
        if is_builtin(spec) {
            if SAFE_MODULES.contains(&module) || SENSITIVE_MODULES.contains(&module) || module == "process" {
                return;
            }
            self.push(
                "code.builtin",
                Class::Review,
                Some(line),
                format!("imports `{module}`, a module of Node that is not on the list of safe ones, so what it can do is not judged"),
            );
        } else {
            self.push(
                "deps.unanalysed",
                Class::Review,
                Some(line),
                format!(
                    "imports `{}`, a package whose code the scan does not read, so what it does is not known",
                    shorten(module)
                ),
            );
        }
    }

    /// A `data:` module is code written in the string: it is read as a file of its own.
    fn data_url(&mut self, spec: &str, line: u32) {
        let Some((head, body)) = spec.strip_prefix("data:").and_then(|rest| rest.split_once(',')) else {
            self.dynamic_load("a `data:` module", line, false);
            return;
        };
        let decoded = if head.ends_with(";base64") {
            base64_decode(body).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        } else {
            percent_decode(body)
        };
        let javascript = head.is_empty() || head.contains("javascript") || head.contains("ecmascript");
        match decoded {
            Some(code) if javascript && self.nested < MAX_NESTED_DEPTH => {
                let nested = analyse(&self.path, &code, self.nested + 1, SourceKind::Module, &self.budget);
                self.merge(nested, line);
            }
            Some(_) if !javascript => {}
            _ => self.dynamic_load("a `data:` module", line, false),
        }
    }

    /// Takes what a nested source found, located at `line` of this file.
    fn merge(&mut self, nested: FileScan, line: u32) {
        let nested_net = nested.observed_net();
        self.out.observed.extend(nested.observed);
        self.out.domains.extend(nested.domains);
        self.out.env_names.extend(nested.env_names);
        self.out.mentions.extend(nested.mentions);
        self.out.uses_secrets |= nested.uses_secrets;
        self.out.uses_files |= nested.uses_files;
        self.out.incomplete |= nested.incomplete;
        self.out.dynamic_import |= nested.dynamic_import;
        if nested_net {
            self.flags.net = true;
        }
        if nested.findings.iter().any(|finding| finding.code == "code.eval") {
            self.flags.eval_nonliteral = true;
            self.flags.eval_line = line;
        }
        for mut finding in nested.findings {
            finding.line = Some(line);
            finding.message = format!("(in a `data:` module) {}", finding.message);
            self.out.findings.push(finding);
        }
    }

    pub(super) fn on_require(&mut self, arguments: &[Argument<'_>], line: u32) {
        let Some(first) = arguments.first().and_then(Argument::as_expression) else {
            self.dynamic_load("`require(...)`", line, false);
            return;
        };
        self.load(first, "`require(...)`", line);
    }

    pub(super) fn load(&mut self, expression: &Expression<'_>, what: &str, line: u32) {
        match expression.get_inner_expression() {
            Expression::StringLiteral(literal) => self.module_spec(literal.value.as_str(), line, false),
            other => match fold(other) {
                Some(spec) => {
                    self.module_spec(&spec, line, true);
                    self.push(
                        "code.dynamic_require",
                        Class::Review,
                        Some(line),
                        format!("{what} builds its module name from pieces (`{}`)", shorten(&spec)),
                    );
                }
                None => {
                    let mut probe = Probe::default();
                    probe.visit_expression(other);
                    let hidden = probe.strings.iter().any(|text| HIDDEN_EXEC_STRINGS.contains(&text.as_str()));
                    self.dynamic_load(what, line, hidden);
                }
            },
        }
    }
}
