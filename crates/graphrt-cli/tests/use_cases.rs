//! The use cases under `examples/`, end to end: each example is run by the
//! `graphrt` binary as its header comment tells a user to run it, and the
//! test checks what the user would look at (the answer, the outputs, the
//! files), not only the exit code.
//!
//! Offline: a model is the fake OpenAI endpoint of `common::FakeModel`, an
//! HTTP API a server on a loopback port, embeddings the `hash` embedder.
//!
//! The `live_*` tests run the same examples against the real OpenAI API.
//! They are `#[ignore]`d and also skip unless `GRAPHRT_LIVE_PROVIDERS=1` and
//! `OPENAI_API_KEY` are set. `.github/workflows/live-providers.yml` runs them
//! nightly when the secret is there:
//!
//! ```sh
//! GRAPHRT_LIVE_PROVIDERS=1 OPENAI_API_KEY=... \
//!   cargo test -p graphrt-cli --test use_cases live_ -- --ignored --nocapture
//! ```
#![cfg(feature = "llm")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing, clippy::panic, clippy::print_stdout)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value as Json;

mod common;
use common::FakeModel;

/// The repository root, where the examples' commands are run from.
fn repo() -> PathBuf {
    // No `canonicalize`: on Windows it returns a `\\?\` path, which takes no `/` separators.
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap().to_path_buf()
}

/// A scratch directory, removed afterwards.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        Self(graphrt_core::private_fs::create_fresh_temp_dir(&format!("graphrt-use-case-{name}")).unwrap())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `graphrt <args>` from the repository root, without the config of the
/// machine the tests run on: a scratch home, no plugins, no telemetry, no
/// providers file, and only the model variables in `env`.
fn graphrt(scratch: &Scratch, args: &[&str], env: &[(String, String)]) -> Output {
    let home = scratch.path("home");
    let mut command = Command::new(env!("CARGO_BIN_EXE_graphrt"));
    command
        .args(args)
        .current_dir(repo())
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("GRAPHRT_TELEMETRY", "0")
        .env_remove("GRAPHRT_PROVIDERS")
        .env_remove("GRAPHRT_PLUGIN_PATH")
        .env_remove("GRAPHRT_REPLAY_MODE")
        .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
        .env_remove("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT")
        .env_remove("GRAPHRT_OTEL_PRESET")
        .env_remove("OPENAI_BASE_URL");
    for (name, value) in env {
        command.env(name, value);
    }
    command.output().expect("spawn graphrt")
}

/// `graphrt run <workflow> <args> -o json --no-default-plugins`: the exit
/// code and the result object.
fn run(scratch: &Scratch, workflow: &str, args: &[&str], env: &[(String, String)]) -> (Option<i32>, Json) {
    let mut all = vec!["run", workflow, "--no-default-plugins", "-o", "json"];
    all.extend_from_slice(args);
    let out = graphrt(scratch, &all, env);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let result = serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!("{workflow}: no JSON result ({e})\nstdout: {stdout}\nstderr: {}", String::from_utf8_lossy(&out.stderr))
    });
    (out.status.code(), result)
}

/// [`run`] for a run that must succeed: its outputs.
fn succeeded(scratch: &Scratch, workflow: &str, args: &[&str], env: &[(String, String)]) -> Json {
    let (code, result) = run(scratch, workflow, args, env);
    assert_eq!(code, Some(0), "{workflow}: {result:#}");
    assert_eq!(result["status"], "succeeded", "{workflow}: {result:#}");
    result["outputs"].clone()
}

/// True when the live tests may call the real OpenAI API, else says why not.
fn live_openai() -> bool {
    if std::env::var("GRAPHRT_LIVE_PROVIDERS").ok().as_deref() != Some("1") {
        println!("skipping live use case: set GRAPHRT_LIVE_PROVIDERS=1");
        return false;
    }
    if std::env::var("OPENAI_API_KEY").map_or(true, |key| key.is_empty()) {
        println!("skipping live use case: OPENAI_API_KEY is not set");
        return false;
    }
    true
}

/// The model variables of the caller, for the live tests.
fn openai_env() -> Vec<(String, String)> {
    vec![("OPENAI_API_KEY".to_owned(), std::env::var("OPENAI_API_KEY").unwrap_or_default())]
}

// ---------------------------------------------------------------- approval

/// `examples/approval.yaml`: the run pauses (exit 3) at the review form with
/// the expense in its prompt, and the resumed run takes the branch of the
/// action the reviewer chose, with the reviewer's comment.
#[test]
fn approval_pauses_for_a_reviewer_and_resumes_down_the_chosen_branch() {
    let scratch = Scratch::new("approval");
    let snapshot = scratch.path("approval.snapshot.json");
    let snapshot = snapshot.to_str().unwrap();
    let start = ["--input", "amount:=1200", "--input", "reason=New laptop", "--snapshot-out", snapshot];
    let (code, paused) = run(&scratch, "examples/approval.yaml", &start, &[]);
    assert_eq!(code, Some(3), "a paused run exits with 3: {paused:#}");
    assert_eq!(paused["status"], "paused", "{paused:#}");
    let reason = &paused["reasons"][0];
    assert_eq!(reason["node_id"], "review", "{paused:#}");
    assert_eq!(reason["kind"], "human_input", "{paused:#}");
    assert_eq!(reason["data"]["prompt"], "Approve an expense of 1200 for: New laptop?", "{paused:#}");
    let actions: Vec<&str> =
        reason["data"]["actions"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap()).collect();
    assert_eq!(actions, ["approve", "reject"]);
    assert!(Path::new(snapshot).is_file(), "the snapshot to resume from was written");

    let resume = |answer: &str| {
        let input = format!("review={answer}");
        succeeded(&scratch, "examples/approval.yaml", &["--resume", snapshot, "--resume-input", &input], &[])
    };
    let approved = resume(r#"{"action":"approve","values":{"note":"ok"}}"#);
    assert_eq!(approved["answer"], "Approved 1200 (ok)");
    // The snapshot is the paused run: it can be resumed down the other branch too.
    let rejected = resume(r#"{"action":"reject","values":{"note":"over budget"}}"#);
    assert_eq!(rejected["answer"], "Rejected: over budget");
}

// ---------------------------------------------------------------- branching

/// `examples/branching.yaml`: each priority band reaches its own branch, and
/// the aggregator hands the branch that ran to the reply.
#[test]
fn branching_routes_each_priority_to_its_own_branch() {
    let scratch = Scratch::new("branching");
    let route = |priority: &str| {
        let priority = format!("priority:={priority}");
        let outputs = succeeded(
            &scratch,
            "examples/branching.yaml",
            &["--input", &priority, "--input", "subject=Server down"],
            &[],
        );
        outputs["answer"].as_str().unwrap().to_owned()
    };
    assert_eq!(route("9"), "URGENT: paging on-call for 'Server down' (priority 9)");
    assert_eq!(route("8"), "URGENT: paging on-call for 'Server down' (priority 8)", "8 is urgent (≥ 8)");
    assert_eq!(route("5"), "Queued 'Server down' for the support team (priority 5)");
    assert_eq!(route("4"), "Queued 'Server down' for the support team (priority 4)", "4 is normal (≥ 4)");
    assert_eq!(route("1"), "Added 'Server down' to the backlog (priority 1)");
}

// ---------------------------------------------------------------- iteration

/// `examples/iteration.yaml`: a line total per order (computed in parallel by
/// the JavaScript code node, kept in input order), and the summary with the
/// grand total.
#[cfg(feature = "code")]
#[test]
fn iteration_totals_every_order_line_and_sums_them() {
    let scratch = Scratch::new("iteration");
    let orders =
        r#"orders=[{"sku":"A","qty":2,"price":3.5},{"sku":"B","qty":1,"price":10},{"sku":"C","qty":4,"price":0.25}]"#;
    let outputs = succeeded(&scratch, "examples/iteration.yaml", &["--input", orders], &[]);
    assert_eq!(
        outputs["lines"],
        serde_json::json!([
            { "n": 1, "sku": "A", "total": 7 },
            { "n": 2, "sku": "B", "total": 10 },
            { "n": 3, "sku": "C", "total": 1 }
        ]),
        "{outputs:#}"
    );
    assert_eq!(outputs["summary"], "1. A: 7\n2. B: 10\n3. C: 1\nGrand total: 18", "{outputs:#}");
}

// ---------------------------------------------------------------- http

/// The public API `examples/http.yaml` calls.
#[cfg(feature = "http")]
const HTTP_API: &str = "https://jsonplaceholder.typicode.com";

/// A JSON API on a loopback port shaped like the one `examples/http.yaml`
/// calls: `/users/1` answers 503 the first time (the node retries) and then
/// the user, any other path 404. Keeps the request lines it was sent.
#[cfg(feature = "http")]
fn users_api() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = std::sync::Arc::clone(&seen);
    // The thread ends with the test process.
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let Ok(mut socket) = socket else { continue };
            let mut buffer = [0u8; 8192];
            let read = socket.read(&mut buffer).unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
            let line = request.lines().next().unwrap_or_default().to_owned();
            let accept_json = request.lines().any(|l| l.eq_ignore_ascii_case("accept: application/json"));
            let attempts = {
                let mut log = log.lock().unwrap();
                log.push(line.clone());
                log.iter().filter(|l| l.starts_with("GET /users/1 ")).count()
            };
            let (status, body) = if !line.starts_with("GET /users/1 ") {
                ("404 Not Found", "{}".to_owned())
            } else if attempts == 1 {
                ("503 Service Unavailable", r#"{"error":"warming up"}"#.to_owned())
            } else if !accept_json {
                ("406 Not Acceptable", "{}".to_owned())
            } else {
                let user = serde_json::json!({
                    "id": 1, "name": "Leanne Graham", "email": "Sincere@april.biz",
                    "company": { "name": "Romaguera-Crona" }
                });
                ("200 OK", user.to_string())
            };
            let response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes());
        }
    });
    (base, seen)
}

/// `examples/http.yaml` with its API pointed at `base`.
#[cfg(feature = "http")]
fn http_example_at(scratch: &Scratch, base: &str) -> PathBuf {
    let example = std::fs::read_to_string(repo().join("examples/http.yaml")).unwrap();
    assert!(example.contains(HTTP_API), "examples/http.yaml no longer calls {HTTP_API}");
    let file = scratch.path("http.yaml");
    std::fs::write(&file, example.replace(HTTP_API, base)).unwrap();
    file
}

/// `examples/http.yaml`: the user's name, email and company from the JSON
/// API, after the node retried a 503. Loopback is refused unless
/// `--allow-private-network`, as for any http-request node.
#[cfg(feature = "http")]
#[test]
fn http_fetches_a_user_retrying_a_failed_attempt() {
    let scratch = Scratch::new("http");
    let (base, seen) = users_api();
    let workflow = http_example_at(&scratch, &base);
    let workflow = workflow.to_str().unwrap();

    let (code, refused) = run(&scratch, workflow, &["--input", "user:=1"], &[]);
    assert_ne!(code, Some(0), "loopback without --allow-private-network: {refused:#}");
    assert_eq!(refused["status"], "failed", "{refused:#}");
    assert!(seen.lock().unwrap().is_empty(), "nothing was sent to a private address");

    let outputs = succeeded(&scratch, workflow, &["--input", "user:=1", "--allow-private-network"], &[]);
    assert_eq!(outputs["answer"], "Leanne Graham <Sincere@april.biz> works at Romaguera-Crona", "{outputs:#}");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "one 503, then one retry: {seen:?}");

    let (code, missing) = run(&scratch, workflow, &["--input", "user:=2", "--allow-private-network"], &[]);
    assert_ne!(code, Some(0), "a 404 fails the run: {missing:#}");
    assert_eq!(missing["status"], "failed", "{missing:#}");
}

/// `examples/http.yaml` as it is, against the real public API.
#[cfg(feature = "http")]
#[test]
#[ignore = "calls a public API: GRAPHRT_LIVE_PROVIDERS=1 ... -- --ignored"]
fn live_http_fetches_a_user_from_the_public_api() {
    if std::env::var("GRAPHRT_LIVE_PROVIDERS").ok().as_deref() != Some("1") {
        println!("skipping live use case: set GRAPHRT_LIVE_PROVIDERS=1");
        return;
    }
    let scratch = Scratch::new("live-http");
    let outputs = succeeded(&scratch, "examples/http.yaml", &["--input", "user:=1"], &[]);
    let answer = outputs["answer"].as_str().unwrap();
    assert!(answer.contains(" works at "), "{answer}");
    assert!(answer.contains('@'), "{answer}");
    println!("[use-cases] http: {answer}");
}

// ---------------------------------------------------------------- rag

/// A knowledge config for `examples/rag/rag.yaml` that needs no Ollama: the
/// `hash` embedder and a SQLite store in the scratch directory, and the
/// example's documents ingested into the `handbook` dataset.
#[cfg(feature = "rag")]
fn handbook(scratch: &Scratch) -> PathBuf {
    let store = scratch.path("store.db");
    let knowledge = serde_json::json!({
        "embedders": { "e": { "type": "hash", "dimensions": 256 } },
        "stores": { "local": { "type": "sqlite", "path": store } },
        "datasets": [{ "id": "handbook", "name": "Company handbook", "store": "local", "embedder": "e" }]
    });
    let file = scratch.path("knowledge.json");
    std::fs::write(&file, knowledge.to_string()).unwrap();
    let knowledge = file.to_str().unwrap();
    let out = graphrt(
        scratch,
        &[
            "kb",
            "--knowledge",
            knowledge,
            "ingest",
            "--dataset",
            "handbook",
            "examples/rag/docs/handbook.md",
            "examples/rag/docs/security.html",
        ],
        &[],
    );
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "kb ingest: {said}");
    assert!(said.contains("done: 2 files"), "{said}");
    file
}

/// `examples/rag/rag.yaml`: the passage about leave days is retrieved from
/// the ingested handbook and reaches the model as the system prompt's
/// context, with the question as the user message. The model's text is the
/// answer. Passages under the example's `score_threshold` stay out.
#[cfg(feature = "rag")]
#[test]
fn rag_answers_from_the_retrieved_handbook_passage() {
    let scratch = Scratch::new("rag");
    let knowledge = handbook(&scratch);
    let model = FakeModel::start(&["You get 24 days of paid annual leave per year."]);
    let outputs = succeeded(
        &scratch,
        "examples/rag/rag.yaml",
        &[
            "--knowledge",
            knowledge.to_str().unwrap(),
            "--input",
            "question=How many days of paid annual leave do I get?",
        ],
        &model.env(),
    );
    assert_eq!(outputs["answer"], "You get 24 days of paid annual leave per year.", "{outputs:#}");

    let requests = model.requests();
    assert_eq!(requests.len(), 1, "one model call");
    let body = requests[0].split_once("\r\n\r\n").unwrap().1;
    let body: Json = serde_json::from_str(body).unwrap();
    assert_eq!(body["model"], "gpt-4o-mini");
    let messages = body["messages"].as_array().unwrap();
    let system = messages[0]["content"].as_str().unwrap();
    assert_eq!(messages[0]["role"], "system");
    assert!(system.starts_with("Answer using only the context below."), "{system}");
    assert!(system.contains("24 days of paid annual leave"), "the retrieved passage is the context: {system}");
    assert!(!system.contains("500 USD"), "the expenses passage scores under the threshold: {system}");
    let user = messages.last().unwrap();
    assert_eq!(user["role"], "user");
    assert_eq!(user["content"], "How many days of paid annual leave do I get?");
}

/// `examples/rag/rag.yaml` with the real OpenAI model (still the `hash`
/// embedder): the answer carries the number from the handbook.
#[cfg(feature = "rag")]
#[test]
#[ignore = "calls the OpenAI API: GRAPHRT_LIVE_PROVIDERS=1 OPENAI_API_KEY=... -- --ignored"]
fn live_rag_answers_from_the_handbook() {
    if !live_openai() {
        return;
    }
    let scratch = Scratch::new("live-rag");
    let knowledge = handbook(&scratch);
    let outputs = succeeded(
        &scratch,
        "examples/rag/rag.yaml",
        &[
            "--knowledge",
            knowledge.to_str().unwrap(),
            "--input",
            "question=How many days of paid annual leave do I get?",
        ],
        &openai_env(),
    );
    let answer = outputs["answer"].as_str().unwrap();
    assert!(answer.contains("24"), "{answer}");
    println!("[use-cases] rag: {answer}");
}
