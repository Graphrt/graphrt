//! `graphrt serve` learns, while it runs, that a plugin it runs was yanked as malware: the plugin's process is stopped,
//! the request in flight to it fails with the reason, and so does every later one. The head changes in the middle of the
//! serve (the cache that the check reads is replaced by one that yanks the plugin; no network is involved).
#![cfg(all(feature = "plugin-yank", unix))]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::io::{BufRead, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

const MARKETPLACE: &str = "https://m.invalid";

const PLUGIN: &str = r#"
import json, os, sys, time
with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "pids"), "a") as pids:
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

const WORKFLOW: &str = "graph:
  nodes:
    - { id: start, type: start }
    - { id: p, type: acme.run }
    - { id: end, type: end }
  edges:
    - { source: start, target: p }
    - { source: p, target: end }
";

fn key_pair() -> &'static minisign::KeyPair {
    static KEY_PAIR: std::sync::OnceLock<minisign::KeyPair> = std::sync::OnceLock::new();
    KEY_PAIR.get_or_init(|| minisign::KeyPair::generate_unencrypted_keypair().unwrap())
}

fn now_seconds() -> i64 {
    i64::try_from(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()).unwrap()
}

/// The cache of the last head, as the runtime keeps it, with `reason` as the yank of acme 1.2.0 (`None`: no yank).
fn write_cache(home: &Path, seq: u64, reason: Option<&str>) {
    let now = now_seconds();
    let yanked = reason.map(|reason| serde_json::json!({"1.2.0": reason})).unwrap_or_else(|| serde_json::json!({}));
    let head = format!(
        "{}\n",
        serde_json::json!({
            "schema": "graphrt.head/1", "seq": seq, "generated_at": graphrt_plugin::format_utc_seconds(now),
            "expires_at": "2099-01-01T00:00:00Z",
            "plugins": {"acme": {"stable": "1.2.0", "beta": null, "statements": {"1.2.0": "aa"},
                                 "yanked": yanked, "deprecated": null}},
            "skills": {}
        })
    );
    let digest: String = Sha256::digest(head.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect();
    let pair = key_pair();
    let signature = minisign::sign(
        Some(&pair.pk),
        &pair.sk,
        std::io::Cursor::new(head.as_bytes()),
        Some(&format!("graphrt head seq={seq} sha256={digest}")),
        None,
    )
    .unwrap()
    .into_string();
    let cache = serde_json::json!({
        "base_url": MARKETPLACE, "head": head, "signature": signature, "fetched_at": now, "attempted_at": now
    });
    let path = home.join(".graphrt/plugin-marketplace-head.json");
    let staged = path.with_extension("new");
    std::fs::write(&staged, cache.to_string()).unwrap();
    std::fs::rename(&staged, &path).unwrap();
}

fn http_post(port: u16, path: &str, body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let status = response.split(' ').nth(1).and_then(|code| code.parse().ok()).unwrap_or(0);
    (status, response.split_once("\r\n\r\n").map(|(_, rest)| rest.to_owned()).unwrap_or_default())
}

/// Whether process `pid` runs (a zombie, which only waits to be reaped, does not): `ps` answers on Linux and
/// on macOS, where there is no /proc.
fn alive(pid: u32) -> bool {
    Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .map(|output| {
            let state = String::from_utf8_lossy(&output.stdout);
            output.status.success() && !state.trim().is_empty() && !state.trim().starts_with('Z')
        })
        .unwrap_or(false)
}

fn wait_for(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < timeout, "gave up waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

struct Serve {
    child: std::process::Child,
    log: Arc<Mutex<String>>,
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Serve {
    fn log(&self) -> String {
        self.log.lock().unwrap().clone()
    }
}

fn start(home: &Path, workflow: &Path, port: u16, extra_env: &[(&str, &str)]) -> Serve {
    let mut command = Command::new(env!("CARGO_BIN_EXE_graphrt"));
    command.args(["serve", workflow.to_str().unwrap(), "--addr", &format!("127.0.0.1:{port}")]);
    command
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env_remove("GRAPHRT_PLUGIN_PATH")
        .env_remove("GRAPHRT_PLUGIN_INDEX")
        .env_remove("GRAPHRT_API_KEY")
        .env("GRAPHRT_MARKETPLACE", MARKETPLACE)
        .env("GRAPHRT_PLUGIN_INDEX_KEY", key_pair().pk.to_base64())
        .env("GRAPHRT_PLUGIN_YANK_CHECK_EVERY", "1");
    for (name, value) in extra_env {
        command.env(name, value);
    }
    let mut child = command.stdout(Stdio::null()).stderr(Stdio::piped()).spawn().expect("spawn graphrt");
    let log = Arc::new(Mutex::new(String::new()));
    let stderr = child.stderr.take().unwrap();
    let sink = log.clone();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stderr).lines().map_while(Result::ok) {
            let mut text = sink.lock().unwrap();
            text.push_str(&line);
            text.push('\n');
        }
    });
    let serve = Serve { child, log };
    wait_for("the server", Duration::from_secs(60), || serve.log().contains("graphrt serving"));
    serve
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-serve-yank-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn install_plugin(home: &Path) -> PathBuf {
    let dir = home.join(".graphrt/plugins/acme");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.py"), PLUGIN).unwrap();
    let manifest = serde_json::json!({
        "name": "acme", "version": "1.2.0", "runtime": "process", "command": "python3", "args": ["-u", "plugin.py"],
        "limits": {"timeout_ms": 120_000}, "nodes": [{"kind": "acme.run", "title": "Run"}]
    });
    std::fs::write(dir.join("graphrt-plugin.json"), manifest.to_string()).unwrap();
    dir
}

fn has_python() -> bool {
    Command::new("python3").arg("--version").output().is_ok_and(|output| output.status.success())
}

#[test]
fn a_plugin_that_is_yanked_as_malware_while_serving_is_stopped_and_its_requests_fail_with_the_reason() {
    if !has_python() {
        return;
    }
    let home = scratch("midway");
    let dir = install_plugin(&home);
    write_cache(&home, 5, None);
    let workflow = home.join("flow.yaml");
    std::fs::write(&workflow, WORKFLOW).unwrap();
    let port = free_port();
    let serve = start(&home, &workflow, port, &[]);
    // A request is in flight: the plugin started and was asked to run.
    let running = std::thread::spawn(move || http_post(port, "/v1/workflows/flow/runs", r#"{"inputs": {}}"#));
    let pids = dir.join("pids");
    wait_for("the plugin to start", Duration::from_secs(60), || pids.exists());
    std::thread::sleep(Duration::from_millis(500));
    let started: Vec<u32> =
        std::fs::read_to_string(&pids).unwrap().lines().filter_map(|line| line.parse().ok()).collect();
    assert_eq!(started.len(), 1);
    assert!(alive(started[0]));
    assert!(!serve.log().contains("disabled while serving"), "{}", serve.log());
    // The head changes in the middle: a newer one yanks acme 1.2.0 as malware.
    write_cache(&home, 6, Some("security:malware: steals tokens"));
    wait_for("the plugin to be disabled", Duration::from_secs(30), || serve.log().contains("disabled while serving"));
    let log = serve.log();
    assert!(log.contains("plugin `acme` was disabled while serving") && log.contains("malware"), "{log}");
    // The request in flight failed with the reason, the process is gone, the folder is in quarantine.
    let (_, body) = running.join().unwrap();
    assert!(body.contains("disabled") && body.contains("malware"), "{body}");
    wait_for("the process to stop", Duration::from_secs(10), || !alive(started[0]));
    assert!(!dir.exists(), "the folder was moved to quarantine");
    assert!(home.join(".graphrt/plugins-quarantine").is_dir());
    // A later request fails the same way, and nothing starts the plugin again.
    let (_, body) = http_post(port, "/v1/workflows/flow/runs", r#"{"inputs": {}}"#);
    assert!(body.contains("disabled") && body.contains("malware"), "{body}");
    let state = std::fs::read_to_string(home.join(".graphrt/plugins-state/acme.json")).unwrap();
    assert!(state.contains("\"source\": \"auto\"") && state.contains("quarantined_to"), "{state}");
    drop(serve);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn the_check_can_be_turned_off_in_the_environment_and_then_a_yank_changes_nothing() {
    if !has_python() {
        return;
    }
    let home = scratch("off");
    let dir = install_plugin(&home);
    write_cache(&home, 5, None);
    let workflow = home.join("flow.yaml");
    std::fs::write(&workflow, WORKFLOW).unwrap();
    let port = free_port();
    let serve = start(&home, &workflow, port, &[("GRAPHRT_PLUGIN_YANK_CHECK", "off")]);
    write_cache(&home, 6, Some("security:malware: steals tokens"));
    std::thread::sleep(Duration::from_secs(4));
    assert!(dir.join("graphrt-plugin.json").is_file(), "{}", serve.log());
    assert!(!serve.log().contains("disabled while serving"), "{}", serve.log());
    drop(serve);
    let _ = std::fs::remove_dir_all(&home);
}
