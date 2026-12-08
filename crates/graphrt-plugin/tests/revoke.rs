//! A plugin that is disabled while the host runs: its process is stopped, the request in flight fails with the reason,
//! and nothing starts it again.

#![cfg(all(feature = "process", feature = "yank-disable"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use graphrt_core::engine::{Engine, RunInput};
use graphrt_core::node::{Services, TokioClock};
use graphrt_core::tool::ToolRegistry;
use graphrt_core::{Event, Graph, Registry, Workflow};
use graphrt_plugin::PluginHost;
use serde_json::json;

fn has_python() -> bool {
    std::process::Command::new("python3").arg("--version").output().is_ok_and(|output| output.status.success())
}

/// Starts a process that writes its pid to `pids` (one line per start) and then takes 60 seconds to answer `node.run`.
const SLOW: &str = r#"
import json, os, sys, time
with open("pids", "a") as pids:
    pids.write(str(os.getpid()) + "\n")
for line in sys.stdin:
    message = json.loads(line)
    if message.get("method") == "initialize":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": {"protocol_version": 1}}) + "\n")
    elif message.get("method") == "node.run":
        time.sleep(60)
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": {"outputs": {}}}) + "\n")
    sys.stdout.flush()
"#;

fn plugin(name: &str, pool: bool) -> PathBuf {
    let _ = pool;
    let dir = std::env::temp_dir().join(format!("graphrt-revoke-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.py"), SLOW).unwrap();
    let manifest = json!({
        "name": "slow", "version": "1.2.0", "runtime": "process", "command": "python3", "args": ["-u", "plugin.py"],
        "limits": { "timeout_ms": 120_000 },
        "nodes": [{ "kind": "slow.run", "title": "Run" }],
    });
    std::fs::write(dir.join("graphrt-plugin.json"), manifest.to_string()).unwrap();
    dir
}

fn pids(dir: &Path) -> Vec<u32> {
    std::fs::read_to_string(dir.join("pids")).unwrap_or_default().lines().filter_map(|l| l.parse().ok()).collect()
}

fn alive(pid: u32) -> bool {
    // A process that was killed and is not waited for yet is a zombie of the host: look at its state.
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .map(|stat| !stat.rsplit(')').next().unwrap_or_default().trim_start().starts_with('Z'))
        .unwrap_or(false)
}

async fn run_once(engine: &Engine) -> Vec<Event> {
    tokio::time::timeout(Duration::from_secs(30), engine.run(RunInput::new()).collect()).await.unwrap()
}

fn failure(events: &[Event]) -> (String, String) {
    events
        .iter()
        .find_map(|event| match event {
            Event::NodeFailed { error, error_type, .. } => Some((error_type.clone(), error.clone())),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no failure: {events:?}"))
}

async fn disabled_while_running(pool: bool) {
    let dir = plugin(if pool { "pool" } else { "single" }, pool);
    let mut host = PluginHost::new();
    if pool {
        host = host.with_pool(graphrt_plugin::PoolConfig { size: 2, idle_timeout: None });
    }
    host.load_dir(&dir).unwrap();
    let revoker = host.revoker();
    assert!(revoker.knows("slow"));
    let mut registry = Registry::with_builtins();
    let mut tools = ToolRegistry::new();
    host.register(&mut registry, &mut tools).unwrap();
    let doc = json!({"graph": {
        "nodes": [{"id": "start", "type": "start", "variables": []}, {"id": "p", "type": "slow.run"}],
        "edges": [{"source": "start", "target": "p"}]
    }});
    let graph = Graph::build(Workflow::from_value(doc).unwrap(), &registry).unwrap();
    let engine = Arc::new(
        Engine::new(Arc::new(graph)).with_services(Services::new().with(tools)).with_clock(Arc::new(TokioClock)),
    );

    // A request is in flight (the process started and was asked to run).
    let running = {
        let engine = engine.clone();
        tokio::spawn(async move { run_once(&engine).await })
    };
    for _ in 0..100 {
        if !pids(&dir).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let started = pids(&dir);
    assert!(!started.is_empty(), "the plugin started");

    assert!(revoker.revoke("slow", "yanked as malware by the marketplace (head 9)").await);
    assert!(!revoker.revoke("slow", "again").await, "it is stopped once");
    assert!(!revoker.revoke("other", "no such plugin").await);

    // The request in flight failed at once, saying why.
    let (kind, error) = failure(&running.await.unwrap());
    assert_eq!(kind, "plugin_disabled", "{error}");
    assert!(error.contains("yanked as malware by the marketplace (head 9)"), "{error}");
    // The process is gone, and a later request fails the same way without starting another.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(started.iter().all(|pid| !alive(*pid)), "{started:?} still run");
    let (kind, error) = failure(&run_once(&engine).await);
    assert_eq!(kind, "plugin_disabled", "{error}");
    assert!(error.contains("yanked as malware"), "{error}");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(pids(&dir), started, "nothing started the plugin again");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_plugin_that_is_disabled_stops_and_its_request_fails_with_the_reason() {
    if !has_python() || !Path::new("/proc/self/stat").exists() {
        return;
    }
    disabled_while_running(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pool_of_processes_is_stopped_too_and_the_keeper_does_not_refill_it() {
    if !has_python() || !Path::new("/proc/self/stat").exists() {
        return;
    }
    disabled_while_running(true).await;
}
