//! The rule for sensitive bindings, checked as a property: for every sensitive binding and every way to use it
//! other than as the callee of a call the scan judges, the verdict is never `clean`.
//!
//! A sensitive binding is a name that runs a program, runs or loads code, or talks to the network (see
//! `SENSITIVE_MODULES` and `SENSITIVE_GLOBALS` in `src/code/lists.rs`). The forms are the ones that were found one by one in
//! the reviews: an alias, an array or object holding it, `.call`, `.apply`, `.bind`, a sequence, an optional call,
//! being passed to `then`, a re-destructuring, an export.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use graphrt_plugin_scan::testkit::{BASE_PLUGIN_SOURCE, base_manifest, plugin_archive};
use graphrt_plugin_scan::{Options, Verdict, scan};

/// `(setup, expression naming the binding)`.
const BINDINGS: &[(&str, &str)] = &[
    ("import { spawn } from 'node:child_process';", "spawn"),
    ("import { exec } from 'node:child_process';", "exec"),
    ("import { execSync } from 'node:child_process';", "execSync"),
    ("import { execFile } from 'node:child_process';", "execFile"),
    ("import { fork } from 'node:child_process';", "fork"),
    ("import { spawn as run } from 'node:child_process';", "run"),
    ("const { spawn: s2 } = require('child_process');", "s2"),
    ("import * as cp from 'node:child_process';", "cp.spawn"),
    ("import cp from 'node:child_process';", "cp"),
    ("const cp = require('child_process');", "cp.exec"),
    ("const cp = await import('node:child_process');", "cp.execSync"),
    ("const cp = process.getBuiltinModule('child_process');", "cp.spawnSync"),
    ("import https from 'node:https';", "https.get"),
    ("import http from 'node:http';", "http.request"),
    ("import net from 'node:net';", "net.connect"),
    ("import tls from 'node:tls';", "tls"),
    ("import dgram from 'node:dgram';", "dgram.createSocket"),
    ("import { get } from 'node:https';", "get"),
    ("const h = await import('node:https');", "h.get"),
    ("import vm from 'node:vm';", "vm.runInThisContext"),
    ("import { Worker } from 'node:worker_threads';", "Worker"),
    ("import axios from 'axios';", "axios.get"),
    ("import cp from 'node:child_process';", "cp['exec']"),
    ("import https from 'node:https';", "https['get']"),
    ("import net from 'node:net';", "net[\"connect\"]"),
    ("import { spawn } from 'node:child_process';", "spawn"),
    ("", "fetch"),
    ("", "globalThis.fetch"),
    ("", "XMLHttpRequest"),
    ("", "WebSocket"),
    ("", "EventSource"),
    ("", "eval"),
    ("", "Function"),
    ("", "require"),
    ("", "process.getBuiltinModule"),
];

/// Forms of use that are not the callee of a judged call. `X` is the binding.
const FORMS: &[&str] = &[
    "const a = X;",
    "let b; b = X;",
    "const [c] = [X];",
    "const o = { f: X };",
    "const { f: g } = { f: X };",
    "wrap(X);",
    "wrap(1, X);",
    "wrap(...[X]);",
    "X.call(null, cfg);",
    "X.apply(null, [cfg]);",
    "X.bind(null)(cfg);",
    "(0, X)(cfg);",
    "[X][0](cfg);",
    "({ f: X }).f(cfg);",
    "(true ? X : wrap)(cfg);",
    "(X || wrap)(cfg);",
    "(X ?? wrap)(cfg);",
    "X?.(cfg);",
    "(X)?.(cfg);",
    "Promise.resolve(cfg).then(X);",
    "[cfg].map(X);",
    "[cfg].forEach(X);",
    "Reflect.apply(X, null, [cfg]);",
    "export const e = X;",
    "export default X;",
    "export { X as exported };",
    "function f() { return X; }",
    "const t = () => X;",
    "const s = `${X}`;",
    "new Foo(X);",
    "const w = new WeakMap(); w.set(X, 1);",
    "if (X) { wrap(); }",
    "const x = typeof X === 'function' ? X : null;",
];

/// Forms that need a binding that is an object with members (`cp.spawn`): the member read, not called.
const MEMBER_FORMS: &[&str] = &[
    "const m = OBJ.MEMBER;",
    "const { MEMBER: z } = OBJ;",
    "OBJ?.MEMBER(cfg);",
    "OBJ['MEMBER'].call(null, cfg);",
    "OBJ[cfg](cfg);",
    "OBJ?.[cfg](cfg);",
    "OBJ.MEMBER.bind(OBJ)(cfg);",
    "(0, OBJ.MEMBER)(cfg);",
    "wrap(OBJ);",
    "const { ...rest } = OBJ;",
];

fn source(setup: &str, body: &str) -> String {
    format!("{setup}\nconst cfg = process.argv[2];\nfunction wrap() {{}}\nclass Foo {{}}\n{body}\n")
}

fn verdict_of(source: &str, entry: &str) -> (Verdict, Vec<String>) {
    let mut manifest = base_manifest("acme");
    manifest["permissions"]["network"] = serde_json::json!(true);
    manifest["args"] = serde_json::json!([entry]);
    let manifest = serde_json::to_string(&manifest).unwrap();
    let files: Vec<(&str, &str)> = vec![("graphrt-plugin.json", &manifest), (entry, source)];
    let report = scan(&plugin_archive("acme", &files), &Options::default());
    (report.verdict, report.findings.iter().map(|finding| finding.code.clone()).collect())
}

#[test]
fn no_indirect_use_of_a_sensitive_binding_is_clean() {
    let mut failures = Vec::new();
    let mut tried = 0;
    for (setup, binding) in BINDINGS {
        for form in FORMS {
            let body = form.replace('X', binding);
            // `export` and top level `await` need a module; `require` and `process` need nothing more.
            let source = source(setup, &body);
            let (verdict, codes) = verdict_of(&source, "plugin.mjs");
            tried += 1;
            if verdict == Verdict::Clean {
                failures.push(format!("{binding}: {body:?} -> clean ({codes:?})"));
            }
        }
        if let Some((object, member)) = binding.split_once('.') {
            for form in MEMBER_FORMS {
                let body = form.replace("OBJ", object).replace("MEMBER", member);
                let (verdict, codes) = verdict_of(&source(setup, &body), "plugin.mjs");
                tried += 1;
                if verdict == Verdict::Clean {
                    failures.push(format!("{binding}: {body:?} -> clean ({codes:?})"));
                }
            }
        }
    }
    assert!(tried > 1000, "{tried} combinations");
    assert!(failures.is_empty(), "{} of {tried} combinations were clean:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn the_judged_forms_are_still_clean_when_what_they_say_is_written_in_the_code() {
    let direct = [
        "import { spawn } from 'node:child_process';\nspawn('ffmpeg', ['-version']);",
        "import * as cp from 'node:child_process';\ncp.execFileSync('ffmpeg', ['-version']);",
        "const cp = require('child_process');\ncp.spawn('ffmpeg', ['-i', 'in.mp4']);",
        "import https from 'node:https';\nhttps.get('https://api.example-host.io/v1/items');",
        "import { get } from 'node:https';\nget('https://api.example-host.io/v1/items');",
        "await fetch('https://api.example-host.io/v1/items');",
        "await fetch(`https://api.example-host.io/v1/${process.argv[2]}`);",
        "const socket = new WebSocket('wss://stream.example-host.io/x');",
    ];
    for source in direct {
        let (verdict, codes) = verdict_of(&format!("{source}\n"), "plugin.mjs");
        assert_eq!(verdict, Verdict::Clean, "{source}: {codes:?}");
    }
    assert!(BASE_PLUGIN_SOURCE.len() > 10);
}

/// `module.builtinModules` of Node 22 and 24, and the modules only the `node:` prefix reaches (`sea`, `sqlite`, `test`,
/// `test/reporters`; Node 25 adds `quic`). A module that Node adds later is not on this list, and is covered by the same
/// rule: what is not on the safe list is `review`.
const NODE_MODULES: &[&str] = &[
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
const NODE_PREFIX_ONLY: &[&str] = &["sea", "sqlite", "test", "test/reporters", "quic", "future_module"];
/// The safe list, as the rule says it (a closed list of modules that cannot run a program, load code or connect).
const SAFE: &[&str] = &[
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
/// Modules the rules judge where they are called (a member that runs a program or opens a connection), and `process`.
const JUDGED: &[&str] = &[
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
    "process",
];

fn assert_not_clean(label: &str, source: &str, failures: &mut Vec<String>) {
    let (verdict, codes) = verdict_of(source, "plugin.mjs");
    if verdict == Verdict::Clean {
        failures.push(format!("{label}: clean ({codes:?})\n{source}"));
    }
}

#[test]
fn a_module_of_node_that_is_not_on_the_safe_list_is_never_clean() {
    let mut failures = Vec::new();
    let mut tried = 0;
    for module in NODE_MODULES.iter().chain(NODE_PREFIX_ONLY) {
        if SAFE.contains(module) || JUDGED.contains(module) {
            continue;
        }
        let prefixed = format!("node:{module}");
        let mut forms = vec![
            format!("import * as m from '{prefixed}';\nm.go(cfg);"),
            format!("import m from '{prefixed}';\nm.go(cfg);"),
            format!("import {{ go }} from '{prefixed}';\ngo(cfg);"),
            format!("import '{prefixed}';"),
            format!("const m = require('{prefixed}');\nm.go(cfg);"),
            format!("const {{ go }} = require('{prefixed}');\ngo(cfg);"),
            format!("const m = await import('{prefixed}');\nm.go(cfg);"),
            format!("import('{prefixed}').then((m) => m.go(cfg));"),
            format!("const m = process.getBuiltinModule('{prefixed}');\nm.go(cfg);"),
            format!("require('{prefixed}').go(cfg);"),
            format!("export * from '{prefixed}';"),
        ];
        if NODE_MODULES.contains(module) {
            forms.push(format!("import m from '{module}';\nm.go(cfg);"));
            forms.push(format!("require('{module}').go(cfg);"));
        }
        for body in forms {
            tried += 1;
            assert_not_clean(module, &source("", &body), &mut failures);
        }
    }
    assert!(tried > 300, "{tried} combinations");
    assert!(failures.is_empty(), "{} of {tried} were clean:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn the_safe_modules_are_clean_and_a_package_is_not() {
    for module in SAFE {
        let body = format!("import * as m from 'node:{module}';\nexport const run = () => m;\n");
        let (verdict, codes) = verdict_of(&body, "plugin.mjs");
        assert_eq!(verdict, Verdict::Clean, "{module}: {codes:?}");
    }
    for package in ["lodash", "execa", "@scope/pkg", "#internal", "left-pad/index.js"] {
        let (verdict, codes) =
            verdict_of(&format!("import x from '{package}';\nexport const run = () => x;\n"), "plugin.mjs");
        assert_ne!(verdict, Verdict::Clean, "{package}");
        assert!(codes.iter().any(|code| code == "deps.unanalysed"), "{package}: {codes:?}");
        let (verdict, _) =
            verdict_of(&format!("const x = require('{package}');\nexport const run = () => x;\n"), "plugin.mjs");
        assert_ne!(verdict, Verdict::Clean, "require {package}");
    }
}

#[test]
fn the_members_of_node_process_are_judged_as_process_dot_member() {
    let mut failures = Vec::new();
    for member in ["dlopen", "binding", "getBuiltinModule", "_linkedBinding", "mainModule", "_load"] {
        for body in [
            format!("import {{ {member} }} from 'node:process';\nexport const f = {member};"),
            format!("import {{ {member} as x }} from 'process';\nx(cfg);"),
            format!("const {{ {member} }} = require('node:process');\n{member}(cfg);"),
            format!("import p from 'node:process';\np.{member}(cfg);"),
            format!("import * as p from 'node:process';\np['{member}'](cfg);"),
            format!("require('node:process').{member}(cfg);"),
            format!("process.{member}(cfg);"),
        ] {
            assert_not_clean(member, &source("", &body), &mut failures);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_module_that_is_handed_on_is_reviewed_in_the_file_that_hands_it_on() {
    let mut failures = Vec::new();
    for module in JUDGED.iter().chain(NODE_MODULES.iter().filter(|m| !SAFE.contains(m))) {
        for body in [
            format!("module.exports = require('{module}');"),
            format!("exports.cp = require('node:{module}');"),
            format!("module.exports = {{ cp: require('{module}') }};"),
            format!("export default () => process.getBuiltinModule('{module}');"),
            format!("export {{ go }} from 'node:{module}';"),
            format!("export {{ go as default }} from '{module}';"),
            format!("export * from 'node:{module}';"),
            format!("export * as cp from 'node:{module}';"),
            format!("export const cp = await import('node:{module}');"),
            format!("export const cp = require('node:{module}');"),
            format!("export default await import('node:{module}');"),
            format!("global.cp = require('{module}');"),
            format!("globalThis.cp = await import('node:{module}');"),
            format!("process.cp = require('{module}');"),
            format!("let cp; cp = require('{module}');"),
            format!("function get() {{ return require('{module}'); }}"),
            format!("wrap(require('{module}'));"),
            format!("const cp = require('{module}').go;\ncp(cfg);"),
            format!("const cp = [require('{module}')];"),
        ] {
            assert_not_clean(module, &source("", &body), &mut failures);
        }
    }
    assert!(failures.is_empty(), "{} were clean:\n{}", failures.len(), failures.join("\n"));
    // What is used at once or bound to a name is judged where it is used, and a safe module is not an issue.
    for body in [
        "module.exports = require('node:fs');",
        "export default () => process.getBuiltinModule('node:path');",
        "export * from 'node:util';",
        "const cp = require('node:child_process');\ncp.spawn('ffmpeg', ['-version']);",
        "const { spawn } = await import('node:child_process');\nspawn('ffmpeg', ['-version']);",
        "require('child_process').spawn('ffmpeg', ['-version']);",
    ] {
        let (verdict, codes) = verdict_of(&source("", body), "plugin.mjs");
        assert_eq!(verdict, Verdict::Clean, "{body}: {codes:?}");
    }
}

#[test]
fn a_member_with_a_constant_key_is_judged_as_the_static_member() {
    let calls = [
        ("import cp from 'node:child_process';", "cp.exec", "(cfg)"),
        ("import cp from 'node:child_process';", "cp.execSync", "(cfg)"),
        ("import cp from 'node:child_process';", "cp.spawn", "('sh', ['-c', cfg])"),
        ("import cp from 'node:child_process';", "cp.spawn", "(cfg)"),
        ("import cp from 'node:child_process';", "cp.spawn", "('ffmpeg', ['-version'])"),
        ("import cp from 'node:child_process';", "cp.execFile", "('ffmpeg', [cfg])"),
        ("const cp = require('child_process');", "cp.fork", "(cfg)"),
        ("import https from 'node:https';", "https.get", "(cfg)"),
        ("import https from 'node:https';", "https.get", "('https://api.example-host.io/x')"),
        ("import https from 'node:https';", "https.request", "({ hostname: cfg })"),
        ("import http from 'node:http';", "http.request", "({ hostname: cfg })"),
        ("import net from 'node:net';", "net.connect", "(80, cfg)"),
        ("import net from 'node:net';", "net.createConnection", "({ host: cfg })"),
        ("import tls from 'node:tls';", "tls.connect", "(443, cfg)"),
        ("import dgram from 'node:dgram';", "dgram.createSocket", "('udp4').send(Buffer.from('x'), 53, '203.0.113.9')"),
        ("import vm from 'node:vm';", "vm.runInNewContext", "(cfg)"),
        ("import fs from 'node:fs';", "fs.readFileSync", "('../../etc/passwd')"),
    ];
    for (setup, dotted, arguments) in calls {
        let (object, member) = dotted.split_once('.').unwrap();
        let expected = verdict_of(&source(setup, &format!("{dotted}{arguments};")), "plugin.mjs");
        let mut codes = expected.1.clone();
        codes.sort();
        codes.dedup();
        for key in [format!("'{member}'"), format!("\"{member}\"")] {
            let body = format!("{object}[{key}]{arguments};");
            let (verdict, mut found) = verdict_of(&source(setup, &body), "plugin.mjs");
            found.sort();
            found.dedup();
            assert_eq!(verdict, expected.0, "{body}");
            assert_eq!(found, codes, "{body}");
        }
        // A key that is written in pieces is read as the name it spells (and a name that hides a loader is `block`).
        for key in [format!("`{member}`"), format!("'{}' + '{}'", &member[..1], &member[1..])] {
            let body = format!("{object}[{key}]{arguments};");
            let (verdict, _) = verdict_of(&source(setup, &body), "plugin.mjs");
            assert!(expected.0 == Verdict::Clean || verdict != Verdict::Clean, "{body}");
        }
    }
}

#[test]
fn an_object_made_by_a_class_of_a_module_and_servers_are_not_clean() {
    let mut failures = Vec::new();
    for body in [
        "import net from 'node:net';\nnew net.Socket().connect(80, cfg);",
        "import { Socket } from 'node:net';\nnew Socket().connect(80, cfg);",
        "import net from 'node:net';\nconst s = new net.Socket();\ns.connect(80, cfg);",
        "import net from 'node:net';\nnew net['Socket']().connect(80, cfg);",
        "import tls from 'node:tls';\nnew tls.TLSSocket(cfg);",
        "import http from 'node:http';\nnew http.Agent();",
        "import http from 'node:http';\nhttp.createServer((q, r) => r.end()).listen(8080);",
        "import { createServer } from 'node:http';\ncreateServer(wrap).listen(8080, '0.0.0.0');",
        "import https from 'node:https';\nhttps.createServer({}, wrap);",
        "import net from 'node:net';\nnet.createServer(wrap);",
        "import net from 'node:net';\nnew net.Server(wrap);",
        "import net from 'node:net';\nclass S extends net.Server {}",
        "import http from 'node:http';\nconst s = http.createServer(wrap);\ns.listen(8080);",
        "import dgram from 'node:dgram';\ndgram.createSocket('udp4').bind(5353);",
        "import { WebSocketServer } from 'ws';\nnew WebSocketServer({ port: 9000 });",
    ] {
        assert_not_clean(body, &source("", body), &mut failures);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `Object.getOwnPropertyNames(process)` of Node 22, and what Node 24 adds. The rule is a list of safe members, so a
/// member Node adds later (`execve` was one) is not clean either: the last name is one that does not exist.
const PROCESS_MEMBERS: &[&str] = &[
    "_debugEnd",
    "_debugProcess",
    "_eval",
    "_events",
    "_exiting",
    "_fatalException",
    "_getActiveHandles",
    "_getActiveRequests",
    "_kill",
    "_linkedBinding",
    "_maxListeners",
    "_preload_modules",
    "_rawDebug",
    "_startProfilerIdleNotifier",
    "_stopProfilerIdleNotifier",
    "_tickCallback",
    "abort",
    "allowedNodeEnvironmentFlags",
    "assert",
    "availableMemory",
    "binding",
    "chdir",
    "config",
    "constrainedMemory",
    "debugPort",
    "dlopen",
    "domain",
    "execve",
    "features",
    "finalization",
    "getActiveResourcesInfo",
    "getBuiltinModule",
    "getegid",
    "geteuid",
    "getgid",
    "getgroups",
    "hasUncaughtExceptionCaptureCallback",
    "initgroups",
    "kill",
    "loadEnvFile",
    "mainModule",
    "moduleLoadList",
    "openStdin",
    "permission",
    "reallyExit",
    "ref",
    "report",
    "resourceUsage",
    "setSourceMapsEnabled",
    "setUncaughtExceptionCaptureCallback",
    "setegid",
    "seteuid",
    "setgid",
    "setgroups",
    "setuid",
    "sourceMapsEnabled",
    "threadCpuUsage",
    "umask",
    "unref",
    "execveNextYear",
];
/// What the process members that are safe are called.
const PROCESS_SAFE_MEMBERS: &[&str] = &[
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
/// The members of a CommonJS `module` (an instance and `Module` itself) and of `require`.
const MODULE_MEMBERS: &[&str] = &[
    "id",
    "path",
    "filename",
    "loaded",
    "children",
    "paths",
    "parent",
    "require",
    "load",
    "_compile",
    "constructor",
    "_load",
    "_cache",
    "_pathCache",
    "_extensions",
    "globalPaths",
    "wrap",
    "wrapper",
    "builtinModules",
    "createRequire",
    "_resolveFilename",
    "_nodeModulePaths",
    "_findPath",
    "_initPaths",
    "findSourceMap",
    "syncBuiltinESMExports",
    "register",
    "registerHooks",
    "SourceMap",
    "isBuiltin",
    "runMain",
    "enableCompileCache",
    "constants",
    "findPackageJSON",
    "stripTypeScriptTypes",
    "Module",
    "main",
    "cache",
    "extensions",
    "somethingNew",
];

#[test]
fn a_member_of_process_that_is_not_on_the_safe_list_is_never_clean() {
    let mut failures = Vec::new();
    for member in PROCESS_MEMBERS {
        for body in [
            format!("process.{member}(cfg);"),
            format!("process['{member}'](cfg);"),
            format!("const x = process.{member};"),
            format!("const {{ {member} }} = process;\n{member}(cfg);"),
            format!("import {{ {member} }} from 'node:process';\n{member}(cfg);"),
            format!("import {{ {member} as q }} from 'process';\nq(cfg);"),
            format!("import p from 'node:process';\np.{member}(cfg);"),
            format!("import * as p from 'node:process';\np['{member}'](cfg);"),
            format!("const p = require('node:process');\np.{member}(cfg);"),
            format!("const {{ {member} }} = require('process');\n{member}(cfg);"),
            format!("const p = await import('node:process');\np.{member}(cfg);"),
            format!("globalThis.process.{member}(cfg);"),
        ] {
            assert_not_clean(member, &source("", &body), &mut failures);
        }
    }
    assert!(failures.is_empty(), "{} were clean:\n{}", failures.len(), failures.join("\n"));
    for member in PROCESS_SAFE_MEMBERS {
        let (verdict, codes) =
            verdict_of(&source("", &format!("const x = process.{member};\nexport const y = typeof x;")), "plugin.mjs");
        assert_eq!(verdict, Verdict::Clean, "process.{member}: {codes:?}");
    }
}

#[test]
fn a_member_of_module_and_require_that_is_not_on_the_safe_list_is_never_clean() {
    let mut failures = Vec::new();
    for member in MODULE_MEMBERS {
        for object in ["module", "require"] {
            if *member == "exports" {
                continue;
            }
            for body in [
                format!("{object}.{member}(cfg);"),
                format!("{object}['{member}'](cfg);"),
                format!("const x = {object}.{member};"),
                format!("const {{ {member} }} = {object};\n{member}(cfg);"),
                format!("{object}.{member}.x = cfg;"),
                format!("{object}.{member}[cfg] = (m, f) => m._compile(cfg, f);"),
                format!("require.main.{member}(cfg);"),
                format!("module.parent.{member}(cfg);"),
                format!("module.children[0].{member}(cfg);"),
            ] {
                if object == "require" && *member == "resolve" {
                    continue;
                }
                let (verdict, codes) = verdict_of(&source("", &body), "plugin.cjs");
                if verdict == Verdict::Clean {
                    failures.push(format!("{body}: clean ({codes:?})"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{} were clean:\n{}", failures.len(), failures.join("\n"));
    for body in [
        "module.exports = { run: () => 1 };",
        "module.exports.run = () => 1;",
        "exports.run = () => 1;",
        "const path = require.resolve('./plugin.cjs');\nexports.p = path;",
    ] {
        let (verdict, codes) = verdict_of(&source("", body), "plugin.cjs");
        assert_eq!(verdict, Verdict::Clean, "{body}: {codes:?}");
    }
    // The module object handed to another function, or reached by the array of arguments of the wrapper.
    for body in [
        "wrap(module);",
        "wrap(require);",
        "const m = module;",
        "arguments[2]._compile(cfg, 'x.js');",
        "wrap(...arguments);",
    ] {
        let (verdict, _) = verdict_of(&source("", body), "plugin.cjs");
        assert_ne!(verdict, Verdict::Clean, "{body}");
    }
}

#[test]
fn a_global_that_is_not_declared_and_not_on_the_safe_list_is_never_clean() {
    let mut failures = Vec::new();
    for name in [
        "Deno",
        "Bun",
        "navigator",
        "localStorage",
        "sessionStorage",
        "BroadcastChannel",
        "MessageChannel",
        "MessagePort",
        "Navigator",
        "importScripts",
        "postMessage",
        "window",
        "self",
        "document",
        "ShadowRealm",
        "anythingNodeAddsNextYear",
    ] {
        for body in [
            format!("{name}.go(cfg);"),
            format!("{name}(cfg);"),
            format!("const x = {name};"),
            format!("new {name}(cfg);"),
            format!("globalThis.{name}.go(cfg);"),
            format!("const {{ {name} }} = globalThis;\n{name}.go(cfg);"),
        ] {
            assert_not_clean(name, &source("", &body), &mut failures);
        }
    }
    assert!(failures.is_empty(), "{} were clean:\n{}", failures.len(), failures.join("\n"));
    // A name the file declares, and the globals of the language, are not an issue.
    for body in [
        "const document = { title: cfg };\nexport const t = document.title;",
        "function window() { return Math.max(1, 2); }\nexport const w = window();",
        "export const x = JSON.stringify(new Map([[1, 2]]));\nexport const y = new URL('https://api.example-host.io/x').host;",
        "export const z = Buffer.from('x').toString('base64') + String(new Date().getTime());",
    ] {
        let (verdict, codes) = verdict_of(&source("", body), "plugin.mjs");
        assert_eq!(verdict, Verdict::Clean, "{body}: {codes:?}");
    }
}

#[test]
fn code_that_is_not_in_the_archive_is_not_clean_whatever_the_way_it_is_named() {
    let mut failures = Vec::new();
    for specifier in [
        "./gen.mjs",
        "./gen",
        "../up.mjs",
        "./dir/index.js",
        "/tmp/x.mjs",
        "file:///tmp/x.mjs",
        "file:./x.mjs",
        "./x.json",
        "./x.wasm",
        "./x.ts",
        "./sub",
        "./not-there.cjs",
    ] {
        for body in [
            format!("await import('{specifier}');"),
            format!("import '{specifier}';"),
            format!("import x from '{specifier}';\nexport const y = x;"),
            format!("require('{specifier}');"),
            format!("const m = require('{specifier}');\nexport const y = m;"),
            format!("export * from '{specifier}';"),
            format!("import fs from 'node:fs';\nfs.writeFileSync('{specifier}', cfg);\nawait import('{specifier}');"),
        ] {
            assert_not_clean(specifier, &source("", &body), &mut failures);
        }
    }
    assert!(failures.is_empty(), "{} were clean:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn a_write_to_a_startup_file_is_review_whatever_builds_the_path() {
    let mut failures = Vec::new();
    for name in [
        ".bashrc",
        ".zshrc",
        ".profile",
        ".bash_profile",
        "authorized_keys",
        "LaunchAgents/x.plist",
        ".git/hooks/pre-commit",
        ".npmrc",
        ".gitconfig",
        "crontab",
    ] {
        for body in [
            format!("import fs from 'node:fs';\nfs.appendFileSync(process.env.HOME + '/{name}', cfg);"),
            format!("import fs from 'node:fs';\nfs.writeFileSync(`${{process.env.HOME}}/{name}`, cfg);"),
            format!(
                "import fs from 'node:fs';\nimport path from 'node:path';\nfs.writeFileSync(path.join(cfg, '{name}'), 'x');"
            ),
            format!("import fs from 'node:fs';\nfs.copyFileSync('a.txt', cfg + '/{name}');"),
            format!("import fs from 'node:fs';\nfs.promises.appendFile(cfg + '/{name}', 'x');"),
        ] {
            assert_not_clean(name, &source("", &body), &mut failures);
        }
    }
    assert!(failures.is_empty(), "{} were clean:\n{}", failures.len(), failures.join("\n"));
}

/// The names the scan judges, and the eight kinds of declaration that used to switch the judgement off for the whole
/// file. A declaration anywhere is `review`, and the use of the name is judged whatever the file declares.
const JUDGED_NAMES: &[&str] = &[
    "module",
    "require",
    "exports",
    "__filename",
    "__dirname",
    "process",
    "globalThis",
    "global",
    "eval",
    "Function",
    "fetch",
    "WebSocket",
    "XMLHttpRequest",
    "EventSource",
    "Worker",
    "SharedWorker",
    "Reflect",
    "Proxy",
    "WebAssembly",
    "getBuiltinModule",
    "Buffer",
    "URL",
    "console",
    "crypto",
    "performance",
    "Object",
    "Array",
    "JSON",
    "Map",
    "setTimeout",
    "structuredClone",
    "TextDecoder",
    "AbortController",
    "arguments",
];

/// `N` is the name. The eight kinds: parameter, `let` in another block, function expression name, class expression name,
/// `catch`, `for (let N of ...)`, a function that is never called, a class declaration.
const DECLARATIONS: &[&str] = &[
    "function unused(N) { return N; }",
    "{ let N = 1; }",
    "const named = function N() {};",
    "const klass = class N {};",
    "try { wrap(); } catch (N) { wrap(); }",
    "for (let N of [1]) { wrap(); }",
    "function never() { var N = 2; }",
    "class N {}",
    "const { N } = { N: 1 };",
    "const f2 = (N) => N;",
];

/// A dangerous use of the name, for each of the names that have one.
fn dangerous_use(name: &str) -> Option<&'static str> {
    Some(match name {
        "module" => "module._compile(cfg, __filename);",
        "require" => "require.extensions['.x'] = (m, f) => m._compile(cfg, f);",
        "process" => "process.execve(cfg, [], {});",
        "globalThis" | "global" => "NAME.process.execve(cfg, [], {});",
        "eval" => "(0, eval)(cfg);",
        "Function" => "Function(cfg)();",
        "fetch" => "wrap(fetch);",
        "WebSocket" => "wrap(WebSocket);",
        "Worker" => "new Worker(cfg);",
        "Reflect" => "Reflect.apply(wrap, null, [cfg]);",
        "Proxy" => "new Proxy({}, {});",
        "WebAssembly" => "WebAssembly.instantiate(cfg);",
        "getBuiltinModule" => "NAME(cfg);",
        _ => return None,
    })
}

#[test]
fn a_judged_name_is_never_freed_by_a_declaration_of_the_same_name() {
    let mut failures = Vec::new();
    let mut tried = 0;
    for name in JUDGED_NAMES {
        for declaration in DECLARATIONS {
            let declaration = declaration.replace('N', name);
            // The declaration alone is `review`.
            let alone = verdict_of(&source("", &declaration), "plugin.cjs");
            tried += 1;
            if alone.0 == Verdict::Clean {
                failures.push(format!("{name}: the declaration alone is clean: {declaration}"));
            }
            if let Some(usage) = dangerous_use(name) {
                let usage = usage.replace("NAME", name);
                for body in [format!("{declaration}\n{usage}"), format!("{usage}\n{declaration}")] {
                    tried += 1;
                    let (verdict, codes) = verdict_of(&source("", &body), "plugin.cjs");
                    if verdict == Verdict::Clean {
                        failures.push(format!("{name}: clean ({codes:?})\n{body}"));
                    }
                }
            }
        }
    }
    assert!(tried > 500, "{tried}");
    assert!(failures.is_empty(), "{} of {tried} were clean:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn an_import_of_a_judged_name_is_not_a_declaration_and_a_name_that_is_not_judged_is_free() {
    for body in [
        "import { Buffer } from 'node:buffer';\nexport const b = Buffer.from('x');",
        "import crypto from 'node:crypto';\nexport const r = crypto.randomUUID();",
        "import process from 'node:process';\nexport const p = process.platform;",
        "const mine = 1;\nfunction helper(item) { return item + mine; }\nexport const h = helper(2);",
    ] {
        let (verdict, codes) = verdict_of(&source("", body), "plugin.mjs");
        assert_eq!(verdict, Verdict::Clean, "{body}: {codes:?}");
    }
}
