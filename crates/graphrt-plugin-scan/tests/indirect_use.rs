//! The rule for sensitive bindings, checked as a property: for every sensitive binding and every way to use it
//! other than as the callee of a call the scan judges, the verdict is never `clean`.
//!
//! A sensitive binding is a name that runs a program, runs or loads code, or talks to the network (see
//! `SENSITIVE_MODULES` and `SENSITIVE_GLOBALS` in `src/code.rs`). The forms are the ones that were found one by one in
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
