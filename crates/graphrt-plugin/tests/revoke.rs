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

/// Starts a child and a grandchild (same process group), writes all three pids, then waits.
const FAMILY: &str = r#"
import json, os, subprocess, sys, time
here = os.path.dirname(os.path.abspath(__file__))
child = subprocess.Popen([sys.executable, "-c",
    "import os, subprocess, sys, time\n"
    "g = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(120)'])\n"
    "open(sys.argv[1], 'a').write('grandchild %d\\n' % g.pid)\n"
    "time.sleep(120)", os.path.join(here, "family")])
with open(os.path.join(here, "family"), "a") as family:
    family.write("plugin %d\nchild %d\n" % (os.getpid(), child.pid))
for line in sys.stdin:
    message = json.loads(line)
    if message.get("method") == "initialize":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": {"protocol_version": 1}}) + "\n")
    elif message.get("method") == "node.run":
        time.sleep(120)
    sys.stdout.flush()
"#;

/// The body of [`stopping_a_plugin_needs_no_kill_executable`], run with an empty `PATH` by it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by stopping_a_plugin_needs_no_kill_executable with an empty PATH"]
async fn the_family_of_a_plugin_dies_with_an_empty_path() {
    let Ok(python) = std::env::var("GRAPHRT_TEST_PYTHON") else { return };
    assert!(std::env::var("PATH").unwrap_or_default().is_empty(), "this test runs with an empty PATH");
    let dir = std::env::temp_dir().join(format!("graphrt-revoke-family-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.py"), FAMILY).unwrap();
    let manifest = json!({
        "name": "family", "version": "1.2.0", "runtime": "process", "command": python, "args": ["-u", "plugin.py"],
        "limits": { "timeout_ms": 120_000 }, "nodes": [{ "kind": "family.run", "title": "Run" }],
    });
    std::fs::write(dir.join("graphrt-plugin.json"), manifest.to_string()).unwrap();
    let mut host = PluginHost::new();
    host.load_dir(&dir).unwrap();
    let revoker = host.revoker();
    let mut registry = Registry::with_builtins();
    let mut tools = ToolRegistry::new();
    host.register(&mut registry, &mut tools).unwrap();
    let doc = json!({"graph": {
        "nodes": [{"id": "start", "type": "start", "variables": []}, {"id": "p", "type": "family.run"}],
        "edges": [{"source": "start", "target": "p"}]
    }});
    let graph = Graph::build(Workflow::from_value(doc).unwrap(), &registry).unwrap();
    let engine = Arc::new(
        Engine::new(Arc::new(graph)).with_services(Services::new().with(tools)).with_clock(Arc::new(TokioClock)),
    );
    let running = {
        let engine = engine.clone();
        tokio::spawn(async move { run_once(&engine).await })
    };
    let read = || -> Vec<(String, u32)> {
        std::fs::read_to_string(dir.join("family"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.split_once(' ').and_then(|(who, pid)| Some((who.to_owned(), pid.parse().ok()?))))
            .collect()
    };
    for _ in 0..100 {
        if read().len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let family = read();
    assert_eq!(family.len(), 3, "plugin, child and grandchild started: {family:?}");
    assert!(family.iter().all(|(_, pid)| alive(*pid)));
    assert!(revoker.revoke("family", "yanked as malware").await);
    let _ = running.await.unwrap();
    for _ in 0..50 {
        if family.iter().all(|(_, pid)| !alive(*pid)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let left: Vec<_> = family.iter().filter(|(_, pid)| alive(*pid)).collect();
    assert!(left.is_empty(), "still alive after revoking: {left:?}");
}

/// A distroless image has no `kill` executable: the group of the plugin is killed with the system call.
#[test]
fn stopping_a_plugin_needs_no_kill_executable() {
    if !has_python() || !Path::new("/proc/self/stat").exists() {
        return;
    }
    let python =
        String::from_utf8(std::process::Command::new("sh").args(["-c", "command -v python3"]).output().unwrap().stdout)
            .unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "the_family_of_a_plugin_dies_with_an_empty_path", "--ignored", "--nocapture"])
        .env("PATH", "")
        .env("GRAPHRT_TEST_PYTHON", python.trim())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Never answers `initialize`.
const STUCK_HANDSHAKE: &str = r#"
import sys, time
for line in sys.stdin:
    time.sleep(120)
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugin_in_the_middle_of_its_handshake_does_not_hold_the_revocation_up() {
    if !has_python() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("graphrt-revoke-handshake-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.py"), STUCK_HANDSHAKE).unwrap();
    let manifest = json!({
        "name": "stuck", "version": "1.2.0", "runtime": "process", "command": "python3", "args": ["-u", "plugin.py"],
        "nodes": [{ "kind": "stuck.run", "title": "Run" }],
    });
    std::fs::write(dir.join("graphrt-plugin.json"), manifest.to_string()).unwrap();
    let mut host = PluginHost::new();
    host.load_dir(&dir).unwrap();
    let revoker = host.revoker();
    let mut registry = Registry::with_builtins();
    let mut tools = ToolRegistry::new();
    host.register(&mut registry, &mut tools).unwrap();
    let doc = json!({"graph": {
        "nodes": [{"id": "start", "type": "start", "variables": []}, {"id": "p", "type": "stuck.run"}],
        "edges": [{"source": "start", "target": "p"}]
    }});
    let graph = Graph::build(Workflow::from_value(doc).unwrap(), &registry).unwrap();
    let engine = Arc::new(
        Engine::new(Arc::new(graph)).with_services(Services::new().with(tools)).with_clock(Arc::new(TokioClock)),
    );
    let waiting = {
        let engine = engine.clone();
        tokio::spawn(async move { run_once(&engine).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    let started = std::time::Instant::now();
    assert!(revoker.revoke("stuck", "yanked as malware").await);
    // Neither the revocation nor the request that waits for the start takes the 15 seconds of the handshake.
    let (kind, error) = failure(&waiting.await.unwrap());
    assert_eq!(kind, "plugin_disabled", "{error}");
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}
