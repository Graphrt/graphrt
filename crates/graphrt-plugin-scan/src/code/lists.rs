//! The fixed lists the rules read: modules, globals, files, hosts and paths. Each one is the place to change when a rule must know a name.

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
pub(super) const SENSITIVE_MODULES: [&str; 28] = [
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
pub(super) const DATA_CLASSES: [&str; 2] = ["BlockList", "SocketAddress"];

/// Of those, the ones whose bindings can run code that is not in the archive.
pub(super) const EXEC_MODULES: [&str; 9] =
    ["child_process", "worker_threads", "cluster", "vm", "module", "inspector", "repl", "v8", "wasi"];

/// The Node modules that are safe to import: nothing they offer runs a program, loads code or opens a connection.
/// The list is closed. Every other module of Node is `review` (`code.builtin`), whatever it is and whatever Node adds
/// later, except the ones in `SENSITIVE_MODULES` (judged where they are called) and `process` (judged by the member
/// that is used, as `process.x` is). A bare name that is not a module of Node is a dependency (`deps.unanalysed`).
pub(super) const SAFE_MODULES: [&str; 26] = [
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
pub(super) const BUILTIN_MODULES: [&str; 68] = [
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
pub(super) const PROCESS_SAFE: &[&str] = &[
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
pub(super) const GLOBAL_SAFE: &[&str] = &[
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
pub(super) const HANDLED_GLOBALS: &[&str] = &[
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
pub(super) const STARTUP_FILES: &[&str] = &[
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
pub(super) const SENSITIVE_GLOBALS: [&str; 4] = ["fetch", "XMLHttpRequest", "WebSocket", "EventSource"];

pub(super) const NODE_NET_RAW: [&str; 8] = ["net", "tls", "dgram", "dns", "dns/promises", "http2", "ws", "websocket"];

pub(super) const NODE_NET_HTTP: [&str; 11] =
    ["http", "https", "undici", "node-fetch", "axios", "got", "superagent", "request", "needle", "ky", "cross-fetch"];

pub(super) const SPAWN_MODULES: [&str; 3] = ["child_process", "worker_threads", "cluster"];

/// Modules that run or load code: a name built from pieces that spells one of these is `block`.
pub(super) const HIDDEN_MODULES: [&str; 9] =
    ["child_process", "vm", "module", "worker_threads", "cluster", "inspector", "repl", "v8", "wasi"];

/// Modules that reach into the loader or the engine: using them at all is `review`.
pub(super) const ENGINE_MODULES: [&str; 6] = ["module", "v8", "inspector", "repl", "wasi", "vm"];

pub(super) const SPAWN_CALLS: [&str; 7] =
    ["exec", "execSync", "execFile", "execFileSync", "spawn", "spawnSync", "fork"];

pub(super) const FS_READS: [&str; 13] = [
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
];

pub(super) const FS_WRITES: [&str; 19] = [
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

pub(super) const FS_CHMOD: [&str; 4] = ["chmod", "chmodSync", "fchmod", "lchmod"];

pub(super) const VM_RUN: [&str; 4] = ["runInContext", "runInNewContext", "runInThisContext", "compileFunction"];

pub(super) const HIDDEN_EXEC_STRINGS: [&str; 10] =
    ["eval", "ev", "child_process", "child", "process", "spawn", "exec", "Function", "constructor", "require"];

pub(super) const GLOBALS: [&str; 2] = ["globalThis", "global"];

/// Names that talk to the network when the module that has them is imported.
/// The modules among `SENSITIVE_MODULES` that talk to the network.
pub(super) const NET_MODULES: [&str; 18] = [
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

pub(super) const NET_NAMES: [&str; 9] =
    ["request", "connect", "createConnection", "get", "axios", "got", "ky", "needle", "superagent"];

pub(super) const NET_OBJECTS: [&str; 11] =
    ["http", "https", "http2", "net", "tls", "axios", "got", "undici", "needle", "superagent", "ky"];

pub(super) const NET_CALLS: [&str; 15] = [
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
pub(super) const OUTSIDE_ROOTS: [&str; 5] = ["etc", "root", "home", "Users", "proc"];

/// First directories that are `review` with something after them (`/run/secrets`, but `/run` alone is a route).
pub(super) const OUTSIDE_ROOTS_DEEP: [&str; 9] =
    ["srv", "boot", "dev", "run", "mnt", "media", "sys", "private", "Volumes"];

/// First directories of system programs: a note.
pub(super) const SYSTEM_ROOTS: [&str; 8] = ["usr", "var", "bin", "sbin", "opt", "Applications", "System", "Library"];

/// Path segments that name credentials or a browser profile wherever they are.
pub(super) const SENSITIVE_SEGMENTS: [&str; 8] =
    [".ssh", ".aws", ".gnupg", ".kube", "Keychains", ".mozilla", "google-chrome", "BraveSoftware"];

/// Names of files that are credentials only inside a path (`Cookies` alone is a header, `id_rsa` a test name).
pub(super) const SENSITIVE_IN_PATH: [&str; 9] = [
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

pub(super) const IGNORED_HOSTS: [&str; 10] = [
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
