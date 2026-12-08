//! Recording and replaying beyond models, tools and HTTP: embeddings, the knowledge, code and
//! document nodes, the plugin nodes of a `.grt` bundle, `graphrt eval` and `graphrt serve`, and
//! the `graphrt recording` commands. Every test runs the real `graphrt` process against local fakes.
#![cfg(feature = "record")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

mod common;
use common::FakeModel;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap().to_path_buf()
}

/// What a child keeps of the environment. Windows needs `SYSTEMROOT` for Winsock.
const KEPT_ENV: [&str; 6] = ["PATH", "HOME", "SYSTEMROOT", "WINDIR", "TEMP", "TMP"];

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-reccov-{name}-{}", std::process::id()));
    let _fresh = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn graphrt(args: &[&str], env: &[(String, String)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_graphrt"))
        .args(args)
        .arg("--no-default-plugins")
        .env_clear()
        .envs(std::env::vars().filter(|(name, _)| KEPT_ENV.contains(&name.to_ascii_uppercase().as_str())))
        .env("GRAPHRT_TELEMETRY", "0")
        .envs(env.iter().cloned())
        .output()
        .expect("spawn graphrt")
}

/// `graphrt` without `--no-default-plugins` (for the commands that do not take it).
fn graphrt_plain(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_graphrt"))
        .args(args)
        .env_clear()
        .envs(std::env::vars().filter(|(name, _)| KEPT_ENV.contains(&name.to_ascii_uppercase().as_str())))
        .output()
        .expect("spawn graphrt")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn read_request(socket: &mut std::net::TcpStream) -> String {
    let mut received = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let read = socket.read(&mut buffer).unwrap_or(0);
        if read == 0 {
            break;
        }
        received.extend_from_slice(&buffer[..read]);
        let seen = String::from_utf8_lossy(&received);
        let Some(head_end) = seen.find("\r\n\r\n") else { continue };
        let length = seen
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0))
            })
            .unwrap_or(0usize);
        if received.len() >= head_end + 4 + length {
            break;
        }
    }
    String::from_utf8_lossy(&received).into_owned()
}

/// An OpenAI compatible embeddings service on a local port: the vector of a text comes from its
/// bytes. Counts the requests.
fn embeddings_service() -> (String, Arc<AtomicUsize>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&hits);
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let Ok(mut socket) = socket else { continue };
            let request = read_request(&mut socket);
            counter.fetch_add(1, Ordering::SeqCst);
            let body: serde_json::Value =
                serde_json::from_str(request.split_once("\r\n\r\n").map_or("{}", |(_, b)| b)).unwrap_or_default();
            let texts: Vec<String> = match &body["input"] {
                serde_json::Value::Array(items) => items.iter().filter_map(|t| t.as_str().map(str::to_owned)).collect(),
                other => other.as_str().map(str::to_owned).into_iter().collect(),
            };
            let data: Vec<serde_json::Value> = texts
                .iter()
                .enumerate()
                .map(|(index, text)| {
                    let mut vector = [0.0f32; 8];
                    for (i, byte) in text.bytes().enumerate() {
                        vector[i % 8] += f32::from(byte) / 1000.0;
                    }
                    serde_json::json!({"index": index, "embedding": vector})
                })
                .collect();
            let tokens: usize = texts.iter().map(String::len).sum::<usize>() / 4 + 1;
            let body = serde_json::json!({"data": data, "usage": {"prompt_tokens": tokens, "total_tokens": tokens}})
                .to_string();
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _sent = socket.write_all(head.as_bytes()).and_then(|()| socket.write_all(body.as_bytes()));
        }
    });
    (url, hits)
}

fn entries(recording: &Path) -> Vec<serde_json::Value> {
    let text = std::fs::read_to_string(recording).unwrap();
    text.lines().skip(1).map(|line| serde_json::from_str(line).unwrap()).collect()
}

const KNOWLEDGE_WORKFLOW: &str = r#"version: "1"
name: handbook
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: question, type: paragraph, required: true }
    - id: shout
      type: code
      code_language: javascript
      code: |
        function main({ q }) {
          return { text: q.toUpperCase() };
        }
      variables: [{ variable: q, value_selector: [start, question] }]
      outputs: { text: { type: string } }
    - id: save
      type: knowledge-index
      dataset_id: docs
      document:
        document_id: leave
        text: "Annual leave is 24 days per year. Sick leave is paid."
    - id: find
      type: knowledge-retrieval
      query_variable_selector: [start, question]
      dataset_ids: [docs]
      retrieval_mode: multiple
      multiple_retrieval_config: { top_k: 2, score_threshold: 0 }
    - id: answer
      type: answer
      answer: "{{#shout.text#}} => {{#find.result#}}"
  edges:
    - { source: start, target: shout }
    - { source: shout, target: save }
    - { source: save, target: find }
    - { source: find, target: answer }
"#;

#[test]
fn embeddings_knowledge_and_code_replay_without_a_key_or_a_service() {
    let dir = scratch("knowledge");
    let (embed_url, hits) = embeddings_service();
    let workflow = dir.join("handbook.yaml");
    std::fs::write(&workflow, KNOWLEDGE_WORKFLOW).unwrap();
    let knowledge = dir.join("knowledge.json");
    let config = serde_json::json!({
        "embedders": {"e": {"type": "openai-compatible", "base_url": embed_url, "model": "fake-embed", "api_key_env": "FAKE_EMBED_KEY"}},
        "stores": {"m": {"type": "memory"}},
        "datasets": [{"id": "docs", "store": "m", "embedder": "e"}]
    });
    std::fs::write(&knowledge, config.to_string()).unwrap();
    let recording = dir.join("handbook.jsonl");
    let (wf, kb, rec) = (workflow.to_str().unwrap(), knowledge.to_str().unwrap(), recording.to_str().unwrap());
    let args =
        |mode: &'static str| vec!["run", wf, "--knowledge", kb, "--input", "question=How many leave days?", mode, rec];

    let key = vec![("FAKE_EMBED_KEY".to_owned(), "embed-secret-key-123".to_owned())];
    let recorded = graphrt(&args("--record"), &key);
    assert_eq!(recorded.status.code(), Some(0), "{}", stderr(&recorded));
    let answer = stdout(&recorded);
    assert!(answer.contains("HOW MANY LEAVE DAYS?"), "{answer}");
    assert!(answer.contains("24 days"), "{answer}");
    let recorded_hits = hits.load(Ordering::SeqCst);
    assert!(recorded_hits >= 2, "the index and the search embedded: {recorded_hits}");

    let calls = entries(&recording);
    let of = |kind: &str, target: &str| calls.iter().filter(|e| e["kind"] == kind && e["target"] == target).count();
    assert_eq!(of("node", "code"), 1, "{calls:#?}");
    assert_eq!(of("node", "knowledge-retrieval"), 1);
    assert_eq!(of("embedding", "e"), 1, "the index embeds once, the search is inside its node");
    let embedding = calls.iter().find(|e| e["kind"] == "embedding").unwrap();
    assert_eq!(embedding["node"], "save");
    assert!(embedding["output"]["vectors"][0].as_array().unwrap().len() == 8);
    assert!(embedding["ms"].is_number(), "a call made for real says how long it took");
    assert!(!std::fs::read_to_string(&recording).unwrap().contains("embed-secret-key-123"));

    // Replay: no key for the embedder (it cannot be built), the same answer, no request.
    let replayed = graphrt(&args("--replay"), &[]);
    assert_eq!(replayed.status.code(), Some(0), "{}", stderr(&replayed));
    assert_eq!(stdout(&replayed), answer);
    assert!(stderr(&replayed).contains("replayed 3 call(s)"), "{}", stderr(&replayed));
    assert_eq!(hits.load(Ordering::SeqCst), recorded_hits, "no embedding request in a replay");

    // Another text to index is a miss that names the node, not a silent live call.
    let changed = dir.join("changed.yaml");
    std::fs::write(&changed, KNOWLEDGE_WORKFLOW.replace("24 days per year", "30 days per year")).unwrap();
    let missed = graphrt(
        &[
            "run",
            changed.to_str().unwrap(),
            "--knowledge",
            kb,
            "--input",
            "question=How many leave days?",
            "--replay",
            rec,
        ],
        &[],
    );
    assert_eq!(missed.status.code(), Some(1), "{}", stderr(&missed));
    assert!(stderr(&missed).contains("no recorded embedding call for node `save`"), "{}", stderr(&missed));
    assert_eq!(hits.load(Ordering::SeqCst), recorded_hits);
}

#[test]
fn recording_show_and_diff_read_two_runs_node_by_node() {
    let dir = scratch("read");
    let workflow = dir.join("ask.yaml");
    std::fs::write(
        &workflow,
        r#"version: "1"
name: ask
graph:
  nodes:
    - { id: start, type: start, variables: [{ variable: q, type: paragraph, required: true }] }
    - id: writer
      type: llm
      model: { provider: openai, name: gpt-4o-mini }
      prompt_template: [{ role: user, text: "{{#start.q#}}" }]
    - { id: answer, type: answer, answer: "{{#writer.text#}}" }
  edges:
    - { source: start, target: writer }
    - { source: writer, target: answer }
"#,
    )
    .unwrap();
    let wf = workflow.to_str().unwrap();
    let make = |name: &str, model: &str, reply: &str| {
        let fake = FakeModel::with_usage(&[reply], 40);
        let file = dir.join(name);
        let out = graphrt(
            &["run", wf, "--input", "q=Where is my order?", "--model", model, "--record", file.to_str().unwrap()],
            &fake.env(),
        );
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        file
    };
    let a = make("a.jsonl", "openai/gpt-4o-mini", "It shipped.");
    let b = make("b.jsonl", "openai/gpt-5-mini", "Your order is on its way.");

    let shown = graphrt_plain(&["recording", "show", a.to_str().unwrap()]);
    assert_eq!(shown.status.code(), Some(0), "{}", stderr(&shown));
    let text = stdout(&shown);
    assert!(text.contains("writer") && text.contains("openai/gpt-4o-mini"), "{text}");
    assert!(text.contains("tokens: 20/20 (in/out)"), "{text}");
    assert!(text.contains(" ms") || text.contains(" s"), "a time per node: {text}");
    let json = graphrt_plain(&["recording", "show", a.to_str().unwrap(), "--json"]);
    let overview: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(overview["nodes"][0]["models"][0], "openai/gpt-4o-mini");
    assert_eq!(overview["prompt_tokens"], 20);

    let diff = graphrt_plain(&["recording", "diff", a.to_str().unwrap(), b.to_str().unwrap()]);
    assert_eq!(diff.status.code(), Some(0), "{}", stderr(&diff));
    let text = stdout(&diff);
    assert!(text.contains("writer: differs"), "{text}");
    assert!(text.contains("models: A openai/gpt-4o-mini, B openai/gpt-5-mini"), "{text}");
    assert!(text.contains("answer A: It shipped.") && text.contains("answer B: Your order is on its way."), "{text}");
    let strict = graphrt_plain(&["recording", "diff", a.to_str().unwrap(), b.to_str().unwrap(), "--exit-code"]);
    assert_eq!(strict.status.code(), Some(1));
    let same = graphrt_plain(&["recording", "diff", a.to_str().unwrap(), a.to_str().unwrap(), "--exit-code"]);
    assert_eq!(same.status.code(), Some(0), "{}", stdout(&same));
    assert!(stdout(&same).contains("No node differs"));
    let missing = graphrt_plain(&["recording", "show", dir.join("none.jsonl").to_str().unwrap()]);
    assert_eq!(missing.status.code(), Some(2));
}

#[cfg(feature = "eval")]
#[test]
fn eval_records_every_test_and_replays_them_offline() {
    let dir = scratch("eval");
    std::fs::write(
        dir.join("ask.yaml"),
        r#"version: "1"
name: ask
graph:
  nodes:
    - { id: start, type: start, variables: [{ variable: q, type: paragraph, required: true }] }
    - id: writer
      type: llm
      model: { provider: openai, name: gpt-4o-mini }
      prompt_template: [{ role: user, text: "{{#start.q#}}" }]
    - { id: answer, type: answer, answer: "{{#writer.text#}}" }
  edges:
    - { source: start, target: writer }
    - { source: writer, target: answer }
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("ask.eval.yaml"),
        "workflow: ask.yaml\ntests:\n  - id: one\n    vars: { q: first }\n    assert: [{ type: contains, value: alpha }]\n  - id: two\n    vars: { q: second }\n    assert: [{ type: contains, value: beta }]\ngate: { pass_rate: 1.0 }\n",
    )
    .unwrap();
    let suite = dir.join("ask.eval.yaml");
    let recording = dir.join("ask.jsonl");
    let fake = FakeModel::start(&["alpha", "beta"]);
    // `-j 1` so the fake answers the tests in order.
    let args = |mode: &'static str| vec!["eval", suite.to_str().unwrap(), "-j", "1", mode, recording.to_str().unwrap()];
    let recorded = graphrt(&args("--record"), &fake.env());
    assert_eq!(recorded.status.code(), Some(0), "{}", stderr(&recorded));
    assert_eq!(entries(&recording).iter().filter(|e| e["kind"] == "model").count(), 2);

    let dead = vec![("OPENAI_BASE_URL".to_owned(), "http://127.0.0.1:1/v1".to_owned())];
    let replayed = graphrt(&args("--replay"), &dead);
    assert_eq!(replayed.status.code(), Some(0), "{}", stderr(&replayed));
    assert!(stderr(&replayed).contains("replayed 2 call(s)"), "{}", stderr(&replayed));
    assert_eq!(fake.requests().len(), 2, "the replay made no model call");

    // A test whose input is not in the recording fails the eval and says why.
    std::fs::write(
        dir.join("ask.eval.yaml"),
        "workflow: ask.yaml\ntests:\n  - id: one\n    vars: { q: first }\n    assert: [{ type: contains, value: alpha }]\n  - id: two\n    vars: { q: third }\n    assert: [{ type: contains, value: beta }]\n",
    )
    .unwrap();
    let missed = graphrt(&args("--replay"), &dead);
    assert_ne!(missed.status.code(), Some(0), "{}", stderr(&missed));
    assert!(stderr(&missed).contains("no recorded model call"), "{}", stderr(&missed));
}

#[test]
fn a_bundled_wasm_plugin_node_is_recorded_and_replayed() {
    let dir = scratch("bundle");
    let workflow = dir.join("slug.yaml");
    std::fs::write(
        &workflow,
        r#"version: "1"
name: slugger
graph:
  nodes:
    - { id: start, type: start, variables: [{ variable: text, type: text-input, required: true }] }
    - { id: slug, type: slugify, text: "{{#start.text#}}" }
    - { id: end, type: end, outputs: [{ variable: slug, value_selector: [slug, slug] }] }
  edges:
    - { source: start, target: slug }
    - { source: slug, target: end }
"#,
    )
    .unwrap();
    let bundle = dir.join("slug.grt");
    let plugins = repo().join("plugins/examples/wasm-text-tools");
    let built = graphrt(
        &[
            "bundle",
            "build",
            workflow.to_str().unwrap(),
            "--plugins",
            plugins.to_str().unwrap(),
            "-o",
            bundle.to_str().unwrap(),
        ],
        &[],
    );
    assert!(built.status.success(), "{}", stderr(&built));
    let recording = dir.join("slug.jsonl");
    let (grt, rec) = (bundle.to_str().unwrap(), recording.to_str().unwrap());
    let recorded = graphrt(&["run", grt, "--input", "text=Hello Bundle", "--record", rec], &[]);
    assert_eq!(recorded.status.code(), Some(0), "{}", stderr(&recorded));
    let calls = entries(&recording);
    assert_eq!(calls.iter().filter(|e| e["kind"] == "node" && e["target"] == "slugify").count(), 1, "{calls:#?}");
    let replayed = graphrt(&["run", grt, "--input", "text=Hello Bundle", "--replay", rec], &[]);
    assert_eq!(replayed.status.code(), Some(0), "{}", stderr(&replayed));
    assert_eq!(stdout(&replayed), stdout(&recorded));
    assert!(stderr(&replayed).contains("replayed 1 call(s)"), "{}", stderr(&replayed));
    let other = graphrt(&["run", grt, "--input", "text=Another Text", "--replay", rec], &[]);
    assert_eq!(other.status.code(), Some(1), "{}", stderr(&other));
    assert!(stderr(&other).contains("no recorded node call for node `slug`"), "{}", stderr(&other));
}

#[cfg(feature = "serve")]
mod serve {
    use std::process::{Child, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    fn start(workflow: &Path, port: u16, mode: &str, recording: &Path, env: &[(String, String)]) -> Child {
        Command::new(env!("CARGO_BIN_EXE_graphrt"))
            .args(["serve", workflow.to_str().unwrap(), "--addr", &format!("127.0.0.1:{port}")])
            .args([mode, recording.to_str().unwrap(), "--no-default-plugins"])
            .env_clear()
            .envs(std::env::vars().filter(|(name, _)| KEPT_ENV.contains(&name.to_ascii_uppercase().as_str())))
            .env("GRAPHRT_TELEMETRY", "0")
            .envs(env.iter().cloned())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn graphrt serve")
    }

    /// POST a run and return the body of the answer, retried until the server listens.
    fn run(port: u16, workflow: &str, inputs: &serde_json::Value) -> serde_json::Value {
        let body = serde_json::json!({ "inputs": inputs }).to_string();
        let request = format!(
            "POST /v1/workflows/{workflow}/runs HTTP/1.1\r\nhost: 127.0.0.1\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) {
                stream.write_all(request.as_bytes()).unwrap();
                let mut response = String::new();
                let _read = stream.read_to_string(&mut response);
                if let Some((_, body)) = response.split_once("\r\n\r\n") {
                    let json = body.find('{').map_or(body, |at| &body[at..]);
                    let end = json.rfind('}').map_or(json.len(), |at| at + 1);
                    return serde_json::from_str(&json[..end]).unwrap_or_else(|e| panic!("{e}: {response}"));
                }
            }
            assert!(Instant::now() < deadline, "the server did not answer");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn serve_records_the_runs_it_makes_and_replays_them_without_a_model() {
        let dir = scratch("serve");
        let workflow = dir.join("ask.yaml");
        std::fs::write(
            &workflow,
            r#"version: "1"
name: ask
graph:
  nodes:
    - { id: start, type: start, variables: [{ variable: q, type: paragraph, required: true }] }
    - id: writer
      type: llm
      model: { provider: openai, name: gpt-4o-mini }
      prompt_template: [{ role: user, text: "{{#start.q#}}" }]
    - { id: answer, type: answer, answer: "{{#writer.text#}}" }
  edges:
    - { source: start, target: writer }
    - { source: writer, target: answer }
"#,
        )
        .unwrap();
        let recording = dir.join("serve.jsonl");
        let fake = FakeModel::start(&["It shipped."]);
        let port = free_port();
        let mut server = start(&workflow, port, "--record", &recording, &fake.env());
        let recorded = run(port, "ask", &serde_json::json!({"q": "Where is my order?"}));
        let _ = server.kill();
        let _ = server.wait();
        assert_eq!(recorded["outputs"]["answer"], "It shipped.", "{recorded}");
        assert_eq!(entries(&recording).iter().filter(|e| e["kind"] == "model").count(), 1);

        let dead = vec![("OPENAI_BASE_URL".to_owned(), "http://127.0.0.1:1/v1".to_owned())];
        let port = free_port();
        let mut server = start(&workflow, port, "--replay", &recording, &dead);
        let replayed = run(port, "ask", &serde_json::json!({"q": "Where is my order?"}));
        let missed = run(port, "ask", &serde_json::json!({"q": "Something else?"}));
        let _ = server.kill();
        let _ = server.wait();
        assert_eq!(replayed["outputs"]["answer"], "It shipped.", "{replayed}");
        assert_eq!(fake.requests().len(), 1, "the replaying server made no model call");
        assert!(missed.to_string().contains("no recorded model call"), "{missed}");
    }

    /// One request with the API key, the answer's status and body.
    fn call(port: u16, method: &str, path: &str, body: &[u8], content_type: &str) -> (u16, String) {
        let head = format!(
            "{method} {path} HTTP/1.1\r\nhost: 127.0.0.1\r\nauthorization: Bearer doc-key\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) {
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(body).unwrap();
                let mut response = String::new();
                let _read = stream.read_to_string(&mut response);
                let status = response.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                return (status, response.split_once("\r\n\r\n").map_or_else(String::new, |(_, b)| b.to_owned()));
            }
            assert!(Instant::now() < deadline, "the server did not answer");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn a_document_a_run_extracts_is_recorded_and_replayed() {
        let dir = scratch("serve-document");
        let workflow = dir.join("doc.yaml");
        std::fs::write(
            &workflow,
            r#"version: "1"
name: doc
graph:
  nodes:
    - { id: start, type: start }
    - { id: read, type: document-extractor, variable_selector: [sys, files] }
    - { id: answer, type: answer, answer: "{{#read.text#}}" }
  edges:
    - { source: start, target: read }
    - { source: read, target: answer }
"#,
        )
        .unwrap();
        let recording = dir.join("doc.jsonl");
        let go = |mode: &str, text: &str, name: &str| {
            let workspace = dir.join("workspace");
            let _fresh = std::fs::remove_dir_all(&workspace);
            std::fs::create_dir_all(&workspace).unwrap();
            let port = free_port();
            let mut server = Command::new(env!("CARGO_BIN_EXE_graphrt"))
                .args(["serve", workflow.to_str().unwrap(), "--addr", &format!("127.0.0.1:{port}")])
                .args([mode, recording.to_str().unwrap(), "--no-default-plugins", "--workspace"])
                .arg(&workspace)
                .args(["--workspace-api", "key"])
                .env_clear()
                .envs(std::env::vars().filter(|(name, _)| KEPT_ENV.contains(&name.to_ascii_uppercase().as_str())))
                .env("GRAPHRT_TELEMETRY", "0")
                .env("GRAPHRT_API_KEY", "doc-key")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn graphrt serve");
            let (status, _) =
                call(port, "PUT", &format!("/v1/files/content?path=uploads/{name}.txt"), text.as_bytes(), "text/plain");
            assert!((200..300).contains(&status), "upload: {status}");
            let body = serde_json::json!({"files": [format!("workspace:uploads/{name}.txt")]}).to_string();
            let (_, answer) = call(port, "POST", "/v1/workflows/doc/runs", body.as_bytes(), "application/json");
            let _ = server.kill();
            let _ = server.wait();
            answer
        };
        let recorded = go("--record", "hello document", "a");
        assert!(recorded.contains("hello document"), "{recorded}");
        assert_eq!(entries(&recording).iter().filter(|e| e["target"] == "document-extractor").count(), 1);
        let replayed = go("--replay", "hello document", "a");
        assert!(replayed.contains("hello document"), "{replayed}");
        // A file is told apart by its reference, not by its bytes: another file is another call.
        let missed = go("--replay", "hello document", "c");
        assert!(missed.contains("no recorded node call"), "{missed}");
    }
}

/// An OpenAI images service on a local port: every request gets a 1x1 PNG. Counts the requests.
fn images_service() -> (String, Arc<AtomicUsize>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&hits);
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let Ok(mut socket) = socket else { continue };
            let _request = read_request(&mut socket);
            counter.fetch_add(1, Ordering::SeqCst);
            let body = serde_json::json!({"data": [{"b64_json":
                "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=="}]})
            .to_string();
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _sent = socket.write_all(head.as_bytes()).and_then(|()| socket.write_all(body.as_bytes()));
        }
    });
    (url, hits)
}

#[test]
fn image_generation_replays_without_a_key_or_an_images_service() {
    let dir = scratch("image");
    let (images_url, hits) = images_service();
    let workflow = dir.join("draw.yaml");
    std::fs::write(
        &workflow,
        r#"version: "1"
name: draw
graph:
  nodes:
    - { id: start, type: start, variables: [{ variable: idea, type: paragraph, required: true }] }
    - id: artist
      type: agent
      model: { provider: anthropic, name: claude-haiku-4-5 }
      instruction: Draw what is asked.
      query: "{{#start.idea#}}"
      tools: [image/*]
      max_iterations: 3
    - { id: answer, type: answer, answer: "{{#artist.text#}}" }
  edges:
    - { source: start, target: artist }
    - { source: artist, target: answer }
"#,
    )
    .unwrap();
    let recording = dir.join("draw.jsonl");
    let workspace = dir.join("workspace");
    let fake = FakeModel::anthropic(vec![
        common::Reply::call("generate", serde_json::json!({"prompt": "a red kite", "output": "kite.png"})),
        common::Reply::text("Drawn to kite.png."),
    ]);
    let (wf, rec, ws) = (workflow.to_str().unwrap(), recording.to_str().unwrap(), workspace.to_str().unwrap());
    let args = |mode: &'static str| {
        vec![
            "run",
            wf,
            "--input",
            "idea=a red kite",
            "--workspace",
            ws,
            "--image-tools",
            "--image-model",
            "gpt-image-1",
            mode,
            rec,
        ]
    };
    let mut env = fake.env();
    env.push(("OPENAI_API_KEY".into(), "sk-images-secret-123456".into()));
    env.push(("OPENAI_BASE_URL".into(), images_url));
    let recorded = graphrt(&args("--record"), &env);
    assert_eq!(recorded.status.code(), Some(0), "{}", stderr(&recorded));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(workspace.join("kite.png").is_file(), "the real run wrote the image");
    let text = std::fs::read_to_string(&recording).unwrap();
    assert!(text.contains("image/generate"), "{text}");
    assert!(!text.contains("sk-images-secret-123456"));

    // A replay has no key for the images API and no service: the recorded image is served.
    let _fresh = std::fs::remove_dir_all(&workspace);
    let replayed = graphrt(&args("--replay"), &[]);
    assert_eq!(replayed.status.code(), Some(0), "{}", stderr(&replayed));
    assert_eq!(stdout(&replayed), stdout(&recorded));
    assert_eq!(hits.load(Ordering::SeqCst), 1, "no image request in a replay");
}
