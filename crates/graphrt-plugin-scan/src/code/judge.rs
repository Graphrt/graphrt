//! Judging a name: eval and Function, dynamic loads, indirect uses, globals and bindings of sensitive modules.

use oxc_ast::ast::{Argument, Expression};
use oxc_ast_visit::Visit;

use crate::finding::Class;
use crate::fold::fold;
use crate::host::{Host, classify};

use super::Rules;
use super::collect::Binding;
use super::helpers::{is_dotted_quad, member_callee, unsafe_builtin};
use super::lists::{DATA_CLASSES, EXEC_MODULES, GLOBAL_SAFE, HANDLED_GLOBALS, NET_CALLS, SENSITIVE_GLOBALS};
use super::spawn::Probe;

impl Rules {
    /// `eval` and `Function` in any way that is not a direct call with a literal.
    pub(super) fn eval_like(&mut self, what: &str, line: u32, encoded: bool) {
        self.out.can_load_code = true;
        self.out.observed.insert("dynamic.eval");
        self.flags.eval_nonliteral = true;
        self.flags.eval_line = line;
        if encoded {
            self.push(
                "code.eval",
                Class::Block,
                Some(line),
                format!("{what} runs code taken from the network or decoded from base64 or hex"),
            );
        } else {
            self.push("code.eval", Class::Review, Some(line), format!("{what} runs code that is not a literal"));
        }
    }

    pub(super) fn eval_call(&mut self, what: &str, arguments: &[Argument<'_>], line: u32) {
        let plain_literal = |argument: &Argument<'_>| {
            matches!(argument.as_expression().map(Expression::get_inner_expression), Some(Expression::StringLiteral(_)))
                || matches!(argument.as_expression().map(Expression::get_inner_expression), Some(Expression::TemplateLiteral(template)) if template.expressions.is_empty())
        };
        if !arguments.is_empty() && arguments.iter().all(plain_literal) && !what.contains("Function") {
            return;
        }
        let mut probe = Probe::default();
        for argument in arguments {
            probe.visit_argument(argument);
        }
        self.eval_like(what, line, probe.encoded);
    }

    pub(super) fn dynamic_load(&mut self, what: &str, line: u32, hidden: bool) {
        self.out.dynamic_import = true;
        self.out.can_load_code = true;
        self.flags.eval_nonliteral = true;
        self.flags.eval_line = line;
        self.out.observed.insert("dynamic.require");
        if hidden {
            self.push(
                "code.dynamic_require",
                Class::Block,
                Some(line),
                format!("{what} builds the name of `child_process` or `eval` from pieces"),
            );
        } else {
            self.push(
                "code.dynamic_require",
                Class::Review,
                Some(line),
                format!("{what} loads a module whose name is not a constant, so what it loads cannot be known"),
            );
        }
    }

    pub(super) fn indirect(&mut self, what: &str, line: u32) {
        self.out.observed.insert("dynamic.require");
        self.out.dynamic_import = true;
        self.out.can_load_code = true;
        self.flags.eval_nonliteral = true;
        self.flags.eval_line = line;
        self.push(
            "code.dynamic_require",
            Class::Review,
            Some(line),
            format!("{what}, a way to reach `require` or `eval` that cannot be followed"),
        );
    }

    /// The one rule for sensitive bindings: a reference that is not the callee of a call the rules judge.
    pub(super) fn indirect_use(&mut self, what: &str, line: u32, loads_code: bool) {
        if loads_code {
            self.out.can_load_code = true;
        }
        self.push(
            "code.indirect",
            Class::Review,
            Some(line),
            format!("{what} is used other than as the callee of a call (stored, passed on, `.call`, `.apply`, a sequence, an export), so what it is called with cannot be checked"),
        );
    }

    /// A member of `module` or `require` (or `module` itself): the loader of CommonJS. It is always judged, whatever the
    /// file declares. When the file also declares the name, the object may be an ordinary variable (`const module = await
    /// import(...)` is a common spelling), so it is `review` and not the way to `block` that the loader is.
    pub(super) fn loader_member(&mut self, object: &str, member: &str, line: u32) {
        let what = if member.is_empty() {
            format!("`{object}` used as a value")
        } else {
            format!("`{object}.{member}` reaches the loader")
        };
        if self.declared.contains(object) {
            self.indirect_use(&what, line, true);
        } else {
            self.indirect(&what, line);
        }
    }

    /// A global name that is not declared in the file: `review` unless it is on the list of safe ones or has a rule of
    /// its own. `member` is the name read from `globalThis`, which is declared nowhere.
    pub(super) fn global_name(&mut self, name: &str, member: bool, line: u32) {
        if (!member && self.declared.contains(name))
            || GLOBAL_SAFE.contains(&name)
            || HANDLED_GLOBALS.contains(&name)
            || name.starts_with("_0x")
        {
            return;
        }
        self.push(
            "code.global",
            Class::Review,
            Some(line),
            format!("uses the global `{name}`, which is not on the list of safe ones, so what it does is not judged"),
        );
    }

    /// A reference to a name by itself (not as the object of a member access and not as a direct call).
    pub(super) fn ident_value(&mut self, name: &str, line: u32, direct: bool) {
        if name.starts_with("_0x") && name.len() >= 6 && name.bytes().skip(3).all(|byte| byte.is_ascii_hexdigit()) {
            self.hex_idents += 1;
        }
        match name {
            "eval" | "Function" => {
                self.eval_like(&format!("`{name}` used without a direct call (an indirect eval)"), line, false);
            }
            "require" => self.indirect("`require` used as a value", line),
            "module" => self.loader_member("module", "", line),
            "arguments" if self.function_depth == 0 => {
                // At the top of a CommonJS file `arguments` holds `(exports, require, module, ...)`.
                self.indirect("`arguments` at the top of a file (it holds `require` and `module`)", line);
            }
            "globalThis" | "global" => self.indirect(&format!("`{name}` used as a value"), line),
            "process" => self.indirect("`process` used as a value", line),
            "fetch" | "XMLHttpRequest" => {
                self.net("net.http");
                if !direct {
                    self.indirect_use(&format!("`{name}`"), line, false);
                }
            }
            "WebSocket" | "EventSource" => {
                self.net("net.raw");
                if !direct {
                    self.indirect_use(&format!("`{name}`"), line, false);
                }
            }
            "Worker" | "SharedWorker" => self.worker(line),
            "Server" | "WebSocketServer" => self.server_events.push(line),
            "Reflect" | "Proxy" => self.reflection(&format!("`{name}`"), line),
            "getBuiltinModule" => self.indirect("`getBuiltinModule` used as a value", line),
            "WebAssembly" => {
                self.out.observed.insert("dynamic.eval");
                self.push(
                    "code.eval",
                    Class::Review,
                    Some(line),
                    "`WebAssembly` runs compiled code the scan cannot read".to_owned(),
                );
            }
            "atob" => self.flags.decoder = true,
            "fromCharCode" | "parseInt" => self.flags.char_codes = true,
            "secrets" => self.out.uses_secrets = true,
            "fileOut" => self.out.uses_files = true,
            _ => {}
        }
    }

    /// A member of a sensitive module or global that is read and not called.
    pub(super) fn member_of_sensitive(&mut self, object: &str, what: &str, line: u32) {
        if let Some(binding) = self.bindings.get(object) {
            let loads_code = EXEC_MODULES.contains(&binding.module());
            self.indirect_use(what, line, loads_code);
        } else if SENSITIVE_GLOBALS.contains(&object) {
            self.indirect_use(what, line, false);
        }
    }

    /// An IP address written as a string and given to a call that talks to the network
    /// (`socket.send(buf, 53, '203.0.113.9')`). A list of reserved ranges in a guard is not that.
    pub(super) fn address_arguments(&mut self, callee: &Expression<'_>, arguments: &[Argument<'_>], line: u32) {
        let name = match callee.get_inner_expression() {
            Expression::Identifier(id) => id.name.as_str().to_owned(),
            _ => match member_callee(callee) {
                Some((_, name)) => name,
                None => return,
            },
        };
        let name = name.as_str();
        if !(NET_CALLS.contains(&name) || matches!(name, "send" | "sendto" | "bind" | "resolve4" | "resolve")) {
            return;
        }
        for argument in arguments {
            if let Some(text) = argument.as_expression().and_then(fold)
                && is_dotted_quad(&text)
                && let Some(Host::Ip { text: address, public: true }) = classify(&text)
                && self.ip_candidates.len() < 200
            {
                self.ip_candidates.push((address, line));
            }
        }
    }

    /// Marks the callee of a call or `new` as judged.
    pub(super) fn mark_direct(&mut self, callee: &Expression<'_>, optional: bool) {
        if optional {
            return;
        }
        match callee.get_inner_expression() {
            Expression::Identifier(id) => {
                self.direct_idents.insert(id.span.start);
            }
            Expression::StaticMemberExpression(member) if !member.optional => {
                self.direct_members.insert((member.span.start, member.span.end));
            }
            Expression::ComputedMemberExpression(member) if !member.optional && fold(&member.expression).is_some() => {
                self.direct_members.insert((member.span.start, member.span.end));
            }
            _ => {}
        }
    }

    /// `object[name]` with a name that is not a constant, on an object the file did not build: the way to anything
    /// the object holds, the global object and `process` included.
    pub(super) fn dynamic_member(&mut self, line: u32) {
        self.push(
            "code.dynamic_member",
            Class::Review,
            Some(line),
            "reads a member by a name that is not a constant, on an object this file did not build".to_owned(),
        );
    }

    /// The value of a module that is not safe, loaded where it is neither bound to a name by a declaration nor used at
    /// once as the object of a call, is handed on (`module.exports = require(...)`, `exports.cp = ...`,
    /// `export default () => process.getBuiltinModule(...)`, `global.x = ...`, a return, an argument). Whoever gets it
    /// uses it where this file cannot see, so the file that hands it out is `review`.
    pub(super) fn judge_load(&mut self, start: u32, spec: &str, line: u32) {
        if unsafe_builtin(spec) && !self.judged_loads.contains(&start) {
            let module = spec.strip_prefix("node:").unwrap_or(spec).to_owned();
            self.indirect_use(&format!("the module `{module}` that is loaded here"), line, true);
        }
    }

    /// A class of a sensitive module that only holds data and has no connection to make (`net.BlockList`).
    pub(super) fn data_class(&self, callee: &Expression<'_>) -> bool {
        let name = match callee.get_inner_expression() {
            Expression::Identifier(id) => match self.bindings.get(id.name.as_str()) {
                Some(Binding::Member(_, member)) => Some(member.clone()),
                _ => None,
            },
            _ => member_callee(callee).map(|(_, name)| name),
        };
        name.is_some_and(|name| DATA_CLASSES.contains(&name.as_str()))
    }

    /// Whether a callee is a name bound by importing a sensitive module, or a member of one.
    pub(super) fn is_bound(&self, callee: &Expression<'_>) -> bool {
        match callee.get_inner_expression() {
            Expression::Identifier(id) => self.bindings.contains_key(id.name.as_str()),
            _ => member_callee(callee).is_some_and(|(object, _)| {
                matches!(object.get_inner_expression(), Expression::Identifier(id) if self.bindings.contains_key(id.name.as_str()))
            }),
        }
    }

    /// Whether `expression` is, as far as the file shows, an object the file made itself.
    pub(super) fn proven_local(&self, expression: &Expression<'_>) -> bool {
        self.proven_local_within(expression, 64)
    }

    fn proven_local_within(&self, expression: &Expression<'_>, depth: u32) -> bool {
        if depth == 0 {
            return false;
        }
        match expression.get_inner_expression() {
            Expression::Identifier(id) => self.locals.contains(id.name.as_str()),
            Expression::ThisExpression(_) => self.strict,
            Expression::StaticMemberExpression(member) => self.proven_local_within(&member.object, depth - 1),
            Expression::ComputedMemberExpression(member) => self.proven_local_within(&member.object, depth - 1),
            Expression::ArrayExpression(_) | Expression::ObjectExpression(_) => true,
            _ => false,
        }
    }

    /// A thread that runs code: it can be given a file or a string of code.
    pub(super) fn worker(&mut self, line: u32) {
        self.out.observed.insert("proc.spawn");
        self.out.can_load_code = true;
        self.push(
            "code.worker",
            Class::Review,
            Some(line),
            "starts a worker, which runs code that is not in this file".to_owned(),
        );
    }

    /// Ways to read and change what objects are (`Reflect`, `Proxy`, prototypes, `with`).
    pub(super) fn reflection(&mut self, what: &str, line: u32) {
        self.out.observed.insert("dynamic.eval");
        self.out.can_load_code = true;
        self.flags.eval_nonliteral = true;
        self.flags.eval_line = line;
        self.push(
            "code.reflection",
            Class::Review,
            Some(line),
            format!("{what} reaches objects and functions in a way the scan cannot follow"),
        );
    }
}
