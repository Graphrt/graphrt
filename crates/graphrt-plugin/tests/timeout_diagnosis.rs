//! A request that gets no answer in time says what the host saw: whether the
//! process still runs or how it exited, whether the request was written and
//! flushed, the last bytes read from stdout and the stderr tail.

#![cfg(all(feature = "process", feature = "timeout-diagnosis"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use futures::future::BoxFuture;
use graphrt_core::engine::{Engine, RunInput};
use graphrt_core::node::{Clock, Services, TokioClock};
use graphrt_core::tool::ToolRegistry;
use graphrt_core::{Event, Graph, Registry, Workflow};
use graphrt_plugin::{CallError, LoadedManifest, PluginHost, ProcessTransport, Runtime, Transport};
use serde_json::json;

fn has_python() -> bool {
    std::process::Command::new("python3").arg("--version").output().is_ok_and(|output| output.status.success())
}

/// A plugin directory running `script` with python3, with a 500 ms request timeout.
fn plugin(name: &str, script: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-timeout-diagnosis-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.py"), script).unwrap();
    let manifest = json!({
        "name": "stuck",
        "version": "0.0.1",
        "runtime": "process",
        "command": "python3",
        "args": ["-u", "plugin.py"],
        "limits": { "timeout_ms": 500 },
        "nodes": [{ "kind": "stuck.run", "title": "Run" }],
    });
    std::fs::write(dir.join("graphrt-plugin.json"), manifest.to_string()).unwrap();
    dir
}

/// Answers `initialize`, then starts the answer to `node.run` without ever
/// finishing its line: the host reads the bytes but no response.
const HALF_ANSWER: &str = r#"
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if message.get("method") == "initialize":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": {"protocol_version": 1}}) + "\n")
    elif message.get("method") == "node.run":
        sys.stderr.write("got " + message["id"] + ", answering slowly\n")
        sys.stdout.write('{"jsonrpc": "2.0", "id": "' + message["id"] + '", ')
    sys.stdout.flush()
    sys.stderr.flush()
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_run_timeout_reports_the_write_the_last_output_and_stderr() {
    if !has_python() {
        return;
    }
    let mut host = PluginHost::new();
    host.load_dir(&plugin("half-answer", HALF_ANSWER)).unwrap();
    let mut registry = Registry::with_builtins();
    let mut tools = ToolRegistry::new();
    host.register(&mut registry, &mut tools).unwrap();
    let doc = json!({"graph": {
        "nodes": [{"id": "start", "type": "start", "variables": []}, {"id": "p", "type": "stuck.run"}],
        "edges": [{"source": "start", "target": "p"}]
    }});
    let graph = Graph::build(Workflow::from_value(doc).unwrap(), &registry).unwrap();
    let engine =
        Engine::new(Arc::new(graph)).with_services(Services::new().with(tools)).with_clock(Arc::new(TokioClock));
    let events: Vec<Event> =
        tokio::time::timeout(Duration::from_secs(30), engine.run(RunInput::new()).collect()).await.unwrap();

    let error = events
        .iter()
        .find_map(|event| match event {
            Event::NodeFailed { error, error_type, .. } if error_type == "timeout" => Some(error.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no timeout: {events:?}"));
    assert!(error.contains("timed out after 500 ms"), "{error}");
    assert!(error.contains("still running"), "{error}");
    assert!(error.contains("written and flushed"), "{error}");
    assert!(error.contains("no newline after it"), "{error}");
    assert!(error.contains(r#"\"jsonrpc\": \"2.0\", \"id\": \"r-"#), "the last stdout bytes are quoted: {error}");
    assert!(error.contains("answering slowly"), "the stderr tail is quoted: {error}");
}

/// Leaves a grandchild holding stdout open (in its own session, so the
/// plugin's process group kill does not reach it), then exits: the host never
/// reads end of file, and the handshake gets no answer.
const EXIT_BEHIND_A_GRANDCHILD: &str = r#"
import subprocess, sys
subprocess.Popen(
    [sys.executable, "-c", "import time; time.sleep(5)"],
    stdin=sys.stdin, stdout=sys.stdout, stderr=sys.stderr, start_new_session=True,
)
sys.stderr.write("leaving my child behind\n")
sys.exit(3)
"#;

/// [`TokioClock`] whose waits last at most one second, so the 15 s handshake
/// timeout fires quickly.
#[derive(Debug)]
struct ShortClock;

impl Clock for ShortClock {
    fn now_ms(&self) -> u64 {
        TokioClock.now_ms()
    }

    fn sleep(&self, duration: Duration) -> BoxFuture<'static, ()> {
        TokioClock.sleep(duration.min(Duration::from_secs(1)))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_handshake_timeout_reports_how_the_process_exited() {
    if !has_python() {
        return;
    }
    let plugin = LoadedManifest::from_dir(&plugin("grandchild", EXIT_BEHIND_A_GRANDCHILD)).unwrap();
    let Runtime::Process(runtime) = plugin.manifest.runtime.clone() else { panic!("process runtime") };
    let transport = ProcessTransport::new(plugin, runtime);
    let clock: Arc<dyn Clock> = Arc::new(ShortClock);

    let error = tokio::time::timeout(Duration::from_secs(30), transport.initialize(&clock)).await.unwrap().unwrap_err();
    let CallError::Timeout { ms, diagnosis: Some(diagnosis) } = &error else {
        panic!("not a diagnosed timeout: {error:?}")
    };
    assert_eq!(*ms, 15_000);
    assert!(diagnosis.contains("process exited with code 3"), "{diagnosis}");
    // Request ids are unique per host process, so the handshake's number depends on the tests before it.
    let written = diagnosis.split_once("request `r-").and_then(|(_, rest)| rest.split_once('`'));
    assert!(
        written.is_some_and(|(n, rest)| n.parse::<u64>().is_ok() && rest.starts_with(" written and flushed")),
        "{diagnosis}"
    );
    assert!(diagnosis.contains("nothing read from the plugin's output"), "{diagnosis}");
    assert!(diagnosis.contains("leaving my child behind"), "{diagnosis}");
    assert!(error.to_string().starts_with("plugin request timed out after 15000 ms (process exited"), "{error}");
}
