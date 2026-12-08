//! `graphrt run --record` and `--replay` end to end: an agent with a plugin tool, an HTTP request
//! and a model, recorded against local fakes, then replayed with the fakes gone.
#![cfg(feature = "record")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

mod common;
use common::{FakeModel, Reply};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap().to_path_buf()
}

/// What a child keeps of the environment. Windows needs `SYSTEMROOT` for Winsock.
const KEPT_ENV: [&str; 6] = ["PATH", "HOME", "SYSTEMROOT", "WINDIR", "TEMP", "TMP"];

fn has(program: &str) -> bool {
    Command::new(program).arg("--version").output().is_ok_and(|o| o.status.success())
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-recording-{name}-{}", std::process::id()));
    let _fresh = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A local HTTP service whose every answer holds a new id and a new time, and counts its hits.
fn data_service() -> (String, Arc<AtomicUsize>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/data", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&hits);
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let Ok(mut socket) = socket else { continue };
            let mut buffer = [0u8; 4096];
            let _read = socket.read(&mut buffer);
            let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
            let body =
                format!(r#"{{"id":"00000000-0000-4000-8000-{n:012}","at":"2026-01-01T00:00:{n:02}Z","region":"eu"}}"#);
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _sent = socket.write_all(head.as_bytes()).and_then(|()| socket.write_all(body.as_bytes()));
        }
    });
    (url, hits)
}

fn workflow(dir: &Path, data_url: &str, instruction: &str) -> PathBuf {
    let path = dir.join("support.yaml");
    let text = format!(
        r#"version: "1"
name: support
graph:
  nodes:
    - id: start
      type: start
      variables:
        - {{ variable: question, type: paragraph, required: true }}
        - {{ variable: stamp, type: paragraph, required: true }}
    - id: lookup
      type: http-request
      method: get
      url: "{data_url}"
      headers: "X-Api-Key: super-secret-key-123"
    - id: agent
      type: agent
      model: {{ provider: openai, name: gpt-4o-mini }}
      instruction: "{instruction}"
      query: "{{{{#start.question#}}}} (asked at {{{{#start.stamp#}}}}, region {{{{#lookup.json#}}}})"
      tools: [orders/*]
      max_iterations: 4
    - id: answer
      type: answer
      answer: "{{{{#agent.text#}}}}"
  edges:
    - {{ source: start, target: lookup }}
    - {{ source: lookup, target: agent }}
    - {{ source: agent, target: answer }}
"#
    );
    std::fs::write(&path, text).unwrap();
    path
}

fn run(workflow: &Path, stamp: &str, extra: &[&str], env: &[(String, String)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_graphrt"));
    command
        .arg("run")
        .arg(workflow)
        .args(["--input", "question=Where is order 123?"])
        .args(["--input", &format!("stamp={stamp}")])
        .arg("--plugins")
        .arg(repo().join("examples/evals/agent/plugins"))
        .args(["--no-default-plugins", "--no-config", "--allow-private-network"])
        .args(extra)
        .env_clear()
        .envs(std::env::vars().filter(|(name, _)| KEPT_ENV.contains(&name.to_ascii_uppercase().as_str())))
        .env("GRAPHRT_TELEMETRY", "0")
        .envs(env.iter().cloned());
    command.output().expect("spawn graphrt")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn script() -> Vec<Reply> {
    vec![
        Reply::call("search_orders", serde_json::json!({"order_id": "123"})),
        Reply::text("Order 123 has shipped, delivery Friday."),
    ]
}

const INSTRUCTION: &str = "You are an order desk assistant.";

#[test]
fn a_recorded_run_replays_identically_without_network_and_a_changed_prompt_is_a_clear_miss() {
    if !has("python3") {
        eprintln!("skipping: python3 is required for the example tool plugin");
        return;
    }
    let dir = scratch("cycle");
    let (data_url, hits) = data_service();
    let model = FakeModel::script(script());
    let recording = dir.join("support.jsonl");
    let recording_arg = recording.to_str().unwrap().to_owned();
    let wf = workflow(&dir, &data_url, INSTRUCTION);

    // Record, with real (fake) services and a key that must not reach the file.
    let mut env = model.env();
    env.push(("OPENAI_API_KEY".into(), "sk-test-key-abcdef123456".into()));
    let recorded = run(&wf, "2026-12-08T10:00:00Z", &["--record", &recording_arg], &env);
    assert_eq!(recorded.status.code(), Some(0), "{}", stderr(&recorded));
    let answer = stdout(&recorded);
    assert!(answer.contains("Order 123 has shipped"), "{answer}");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(model.requests().len(), 2);

    let text = std::fs::read_to_string(&recording).unwrap();
    let entries: Vec<serde_json::Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(entries[0]["graphrt_recording"], 1);
    let kinds: Vec<&str> = entries[1..].iter().map(|e| e["kind"].as_str().unwrap()).collect();
    for kind in ["node", "tools", "tool", "model"] {
        assert!(kinds.contains(&kind), "{kinds:?}");
    }
    assert_eq!(kinds.iter().filter(|k| **k == "model").count(), 2);
    for secret in ["super-secret-key-123", "sk-test-key-abcdef123456", "test-key"] {
        assert!(!text.contains(secret), "the recording holds `{secret}`");
    }
    assert!(text.contains("[redacted]"), "the API key header is marked as removed");

    // Replay: other time and id of the caller, no model key, a dead endpoint, the services keep their counts.
    let dead = vec![("OPENAI_BASE_URL".to_owned(), "http://127.0.0.1:1/v1".to_owned())];
    let replayed = run(&wf, "2027-02-03T04:05:06Z", &["--replay", &recording_arg], &dead);
    assert_eq!(replayed.status.code(), Some(0), "{}", stderr(&replayed));
    assert_eq!(stdout(&replayed), answer, "same output");
    assert!(stderr(&replayed).contains("replayed 5 call(s)"), "{}", stderr(&replayed));
    assert_eq!(hits.load(Ordering::SeqCst), 1, "no HTTP call");
    assert_eq!(model.requests().len(), 2, "no model call");

    // A changed prompt is a miss that names the node and the difference.
    let changed = workflow(&dir, &data_url, "You are a pirate.");
    let missed = run(&changed, "2027-02-03T04:05:06Z", &["--replay", &recording_arg], &dead);
    assert_eq!(missed.status.code(), Some(1), "{}", stderr(&missed));
    let message = stderr(&missed);
    assert!(message.contains("no recorded model call for node `agent`"), "{message}");
    assert!(message.contains("messages.0.content") && message.contains("pirate"), "{message}");
    assert!(message.contains("--record-missing"), "{message}");
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // Mixed: what the recording has is replayed, the rest is made for real and added.
    let second = FakeModel::script(vec![
        Reply::call("search_orders", serde_json::json!({"order_id": "123"})),
        Reply::text("Arr, order 123 sails on Friday."),
    ]);
    let mixed = run(&changed, "2027-02-03T04:05:06Z", &["--replay", &recording_arg, "--record-missing"], &second.env());
    assert_eq!(mixed.status.code(), Some(0), "{}", stderr(&mixed));
    assert!(stdout(&mixed).contains("Arr, order 123"), "{}", stdout(&mixed));
    assert_eq!(second.requests().len(), 2, "both model calls were new");
    assert_eq!(hits.load(Ordering::SeqCst), 1, "the HTTP request and the tool call came from the recording");
    let grown = std::fs::read_to_string(&recording).unwrap();
    assert_eq!(grown.lines().count(), text.lines().count() + 2);
    assert!(grown.starts_with(&text), "calls are only appended");

    // And the mixed recording replays the changed workflow offline.
    let again = run(&changed, "2030-01-01T00:00:00Z", &["--replay", &recording_arg], &dead);
    assert_eq!(again.status.code(), Some(0), "{}", stderr(&again));
    assert!(stdout(&again).contains("Arr, order 123"));
}

#[test]
fn a_missing_recording_and_conflicting_flags_are_usage_errors() {
    let dir = scratch("usage");
    let wf = workflow(&dir, "http://127.0.0.1:1/data", INSTRUCTION);
    let missing = dir.join("none.jsonl");
    let out = run(&wf, "now", &["--replay", missing.to_str().unwrap()], &[]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("does not exist") && stderr(&out).contains("--record"), "{}", stderr(&out));
    let both = run(&wf, "now", &["--replay", "a.jsonl", "--record", "b.jsonl"], &[]);
    assert_eq!(both.status.code(), Some(2));
    let lonely = run(&wf, "now", &["--record-missing"], &[]);
    assert_eq!(lonely.status.code(), Some(2));
}

#[test]
fn the_project_config_records_and_replays_every_run() {
    if !has("python3") {
        eprintln!("skipping: python3 is required for the example tool plugin");
        return;
    }
    let dir = scratch("project");
    let (data_url, hits) = data_service();
    let model = FakeModel::script(script());
    let wf = workflow(&dir, &data_url, INSTRUCTION);
    std::fs::write(dir.join("graphrt.yaml"), "recording:\n  file: recordings/{workflow}.jsonl\n  mode: auto\n")
        .unwrap();
    let go = |env: &[(String, String)], stamp: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_graphrt"));
        command
            .arg("run")
            .arg(&wf)
            .args(["--input", "question=Where is order 123?", "--input", &format!("stamp={stamp}")])
            .arg("--plugins")
            .arg(repo().join("examples/evals/agent/plugins"))
            .args(["--no-default-plugins", "--allow-private-network"])
            .env_clear()
            .envs(std::env::vars().filter(|(name, _)| KEPT_ENV.contains(&name.to_ascii_uppercase().as_str())))
            .env("GRAPHRT_TELEMETRY", "0")
            .envs(env.iter().cloned());
        command.output().expect("spawn graphrt")
    };
    let first = go(&model.env(), "2026-01-01T00:00:00Z");
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    assert!(dir.join("recordings/support.jsonl").is_file(), "{}", stderr(&first));
    let second = go(&[], "2026-06-01T12:30:00Z");
    assert_eq!(second.status.code(), Some(0), "{}", stderr(&second));
    assert_eq!(stdout(&second), stdout(&first));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(model.requests().len(), 2);
}
