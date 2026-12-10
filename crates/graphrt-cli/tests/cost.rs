//! `graphrt estimate`, `graphrt run --estimate` and `graphrt savings` against a stub router and a
//! fake model endpoint: no real service, no real model, no cost.
#![cfg(feature = "cost")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

mod common;
use common::FakeModel;
use serde_json::{Value, json};

/// What a child keeps of the environment. Windows needs `SYSTEMROOT` for Winsock.
const KEPT_ENV: [&str; 6] = ["PATH", "HOME", "SYSTEMROOT", "WINDIR", "TEMP", "TMP"];

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-cost-{name}-{}", std::process::id()));
    let _fresh = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// One request the stub router got.
#[derive(Clone, Debug)]
struct Seen {
    path: String,
    auth: Option<String>,
    body: Value,
}

/// A router that answers each `POST /v1/<path>` with a canned JSON body (or 422 for a path it has
/// no answer for), and keeps what it was sent.
struct StubRouter {
    url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl StubRouter {
    fn start(answers: Vec<(&'static str, u16, Value)>) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            let mut asked: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
            for socket in listener.incoming() {
                let Ok(mut socket) = socket else { continue };
                let (path, auth, body) = read_request(&mut socket);
                log.lock().unwrap().push(Seen { path: path.clone(), auth, body });
                // The nth call to a path gets the nth answer given for it, then the last one again.
                let nth = *asked.entry(path.clone()).and_modify(|n| *n += 1).or_insert(0);
                let for_path: Vec<_> = answers.iter().filter(|(p, _, _)| *p == path).collect();
                let (status, reply) = for_path
                    .get(nth.min(for_path.len().saturating_sub(1)))
                    .map_or((404, json!({"error": {"message": "no such call", "code": "not_found"}})), |(_, s, v)| {
                        (*s, v.clone())
                    });
                let text = reply.to_string();
                let head = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    text.len()
                );
                let _sent = socket.write_all(head.as_bytes()).and_then(|()| socket.write_all(text.as_bytes()));
            }
        });
        Self { url, seen }
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn read_request(socket: &mut std::net::TcpStream) -> (String, Option<String>, Value) {
    let mut data = Vec::new();
    let mut buffer = [0u8; 8192];
    let (head_end, length) = loop {
        let n = socket.read(&mut buffer).unwrap();
        data.extend_from_slice(&buffer[..n]);
        if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..pos]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                .unwrap_or(0);
            break (pos + 4, length);
        }
        assert!(n > 0, "the request ended before its head");
    };
    while data.len() < head_end + length {
        let n = socket.read(&mut buffer).unwrap();
        assert!(n > 0, "the request ended before its body");
        data.extend_from_slice(&buffer[..n]);
    }
    let head = String::from_utf8_lossy(&data[..head_end]).into_owned();
    let path = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|p| p.strip_prefix("/v1/"))
        .unwrap_or("")
        .to_owned();
    let auth = head.lines().find_map(|l| {
        l.to_ascii_lowercase().starts_with("authorization:").then(|| l.split_once(':').unwrap().1.trim().to_owned())
    });
    let body = serde_json::from_slice(&data[head_end..head_end + length]).unwrap_or(Value::Null);
    (path, auth, body)
}

fn workflow(dir: &Path) -> PathBuf {
    let path = dir.join("extract.yaml");
    std::fs::write(
        &path,
        r#"version: "1"
name: extract
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: text, type: paragraph, required: true }
    - id: extract
      type: llm
      model: { provider: openai, name: big-model, completion_params: { max_tokens: 200 } }
      prompt_template:
        - { role: system, text: "Extract the invoice total as JSON." }
        - { role: user, text: "{{#start.text#}}" }
    - id: answer
      type: answer
      answer: "{{#extract.text#}}"
  edges:
    - { source: start, target: extract }
    - { source: extract, target: answer }
"#,
    )
    .unwrap();
    path
}

fn graphrt(args: &[&str], env: &[(String, String)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_graphrt"))
        .args(args)
        .env_clear()
        .envs(std::env::vars().filter(|(name, _)| KEPT_ENV.contains(&name.to_ascii_uppercase().as_str())))
        .env("GRAPHRT_TELEMETRY", "0")
        .envs(env.iter().cloned())
        .output()
        .expect("spawn graphrt")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn money(idr: u64, usd_micro: u64) -> Value {
    json!({"idr": idr, "usd_micro": usd_micro})
}

fn span(low: u64, expected: u64, high: u64) -> Value {
    json!({"low": money(low, low * 60), "expected": money(expected, expected * 60), "high": money(high, high * 60)})
}

fn estimate_answer(basis: &str) -> Value {
    json!({
        "basis": basis,
        "idr_per_usd_micro": 19_327_509_607_u64,
        "calls": [{"node": "extract", "model": "big-model", "count": 1, "source": "prompt_size",
                   "cost": span(20, 45, 120)}],
        "total": span(20, 45, 120),
        "notes": []
    })
}

fn router_env(router: &StubRouter) -> Vec<(String, String)> {
    vec![("GRAPHRT_ROUTER_URL".into(), router.url.clone()), ("GRAPHRT_ROUTER_TOKEN".into(), "tok-123".into())]
}

#[test]
fn estimate_prices_the_model_nodes_of_the_workflow_and_shows_rupiah_and_dollars() {
    let dir = scratch("declared");
    let wf = workflow(&dir);
    let router = StubRouter::start(vec![("estimate", 200, estimate_answer("declared"))]);
    let out = graphrt(&["estimate", wf.to_str().unwrap()], &router_env(&router));
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("Rp 20 - Rp 120 (expected Rp 45"), "{text}");
    assert!(text.contains("$0.0012 - $0.0072"), "{text}");
    assert!(text.contains("extract") && text.contains("big-model"), "{text}");
    let seen = router.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].auth.as_deref(), Some("Bearer tok-123"));
    let call = &seen[0].body["calls"][0];
    assert_eq!(
        (call["node"].as_str(), call["model"].as_str(), call["max_output_tokens"].as_u64()),
        (Some("extract"), Some("big-model"), Some(200))
    );
    assert!(call["prompt_chars"].as_u64().unwrap() >= 30);
}

#[test]
fn estimate_with_a_recording_sends_it_and_a_model_override_without_its_provider() {
    let dir = scratch("recording");
    let wf = workflow(&dir);
    let recording = dir.join("run.jsonl");
    std::fs::write(&recording, "{\"graphrt_recording\":1}\n").unwrap();
    let router = StubRouter::start(vec![("estimate", 200, estimate_answer("recording"))]);
    let out = graphrt(
        &[
            "estimate",
            wf.to_str().unwrap(),
            "--recording",
            recording.to_str().unwrap(),
            "--model",
            "openai/cheap",
            "--json",
        ],
        &router_env(&router),
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let shown: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(shown["estimate"]["basis"], "recording");
    let sent = &router.seen()[0].body;
    assert_eq!(sent["recording"], "{\"graphrt_recording\":1}\n");
    assert_eq!(sent["model"], "cheap");
}

#[test]
fn run_estimate_shows_the_cost_and_does_not_run_the_workflow() {
    let dir = scratch("run-estimate");
    let wf = workflow(&dir);
    let router = StubRouter::start(vec![("estimate", 200, estimate_answer("declared"))]);
    let model = FakeModel::start(&["never"]);
    let mut env = router_env(&router);
    env.extend(model.env());
    let out = graphrt(&["run", wf.to_str().unwrap(), "--input", "text=Total 100", "--estimate", "--no-config"], &env);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).contains("Rp 20 - Rp 120"), "{}", stdout(&out));
    assert!(model.requests().is_empty(), "the run did not start");
}

#[test]
fn without_a_router_the_error_says_how_to_give_one() {
    let dir = scratch("norouter");
    let wf = workflow(&dir);
    let out = graphrt(&["estimate", wf.to_str().unwrap()], &[]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("--router-url") && stderr(&out).contains("GRAPHRT_ROUTER_URL"), "{}", stderr(&out));
}

#[test]
fn a_refusal_of_the_router_is_shown_with_its_reason() {
    let dir = scratch("refused");
    let wf = workflow(&dir);
    let router = StubRouter::start(vec![(
        "estimate",
        422,
        json!({"error": {"message": "model big-model has no price in the routing configuration", "code": "model_not_priced"}}),
    )]);
    let out = graphrt(&["estimate", wf.to_str().unwrap()], &router_env(&router));
    assert_ne!(out.status.code(), Some(0));
    assert!(stderr(&out).contains("model_not_priced") && stderr(&out).contains("no price"), "{}", stderr(&out));
}

fn plan_answer(selected: &[&str]) -> Value {
    json!({
        "model_calls": 1,
        "run_cost": span(30, 60, 150),
        "budget_idr": 5000,
        "candidates": selected.iter().map(|m| json!({
            "model": m, "calls": 1, "test_cost": span(1, 2, 5),
            "saving_per_run_if_equivalent": money(50, 3000), "selected": true})).collect::<Vec<_>>(),
        "test_cost": span(1, 2, 5),
        "selected": selected,
    })
}

/// Record the workflow once, against a fake "expensive" model.
fn record(dir: &Path, wf: &Path) -> PathBuf {
    let recording = dir.join("run.jsonl");
    let big = FakeModel::with_usage(&[r#"{"total": 100}"#], 40);
    let out = graphrt(
        &[
            "run",
            wf.to_str().unwrap(),
            "--input",
            "text=Invoice total 100",
            "--record",
            recording.to_str().unwrap(),
            "--no-config",
        ],
        &big.env(),
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    recording
}

#[test]
fn savings_shows_the_plan_and_the_cost_first_and_spends_nothing_without_yes() {
    let dir = scratch("plan");
    let wf = workflow(&dir);
    let recording = record(&dir, &wf);
    let router = StubRouter::start(vec![("savings/plan", 200, plan_answer(&["cheap-model"]))]);
    let cheap = FakeModel::start(&["never"]);
    let mut env = router_env(&router);
    env.extend(cheap.env());
    let out = graphrt(
        &[
            "savings",
            wf.to_str().unwrap(),
            "--recording",
            recording.to_str().unwrap(),
            "--max-test-cost-idr",
            "300",
            "--candidate",
            "cheap-model",
        ],
        &env,
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("cheap-model") && text.contains("the test: Rp 1 - Rp 5"), "{text}");
    assert!(text.contains("add --yes"), "{text}");
    assert!(cheap.requests().is_empty(), "no model call without --yes");
    let seen = router.seen();
    assert_eq!(seen.len(), 1, "only the plan was asked");
    assert_eq!(seen[0].body["max_test_cost_idr"], 300);
    assert_eq!(seen[0].body["models"], json!(["cheap-model"]));
}

#[test]
fn savings_with_yes_replays_on_the_candidate_and_shows_the_advice() {
    let dir = scratch("yes");
    let wf = workflow(&dir);
    let recording = record(&dir, &wf);
    let before = std::fs::read_to_string(&recording).unwrap();
    let advice = json!({
        "nodes": [{"node": "extract", "original_model": "big-model", "action": "switch",
                   "summary": "move node extract from big-model to cheap-model: saves Rp 50 per run, same quality on the recorded run",
                   "saving_per_run": money(50, 3000),
                   "results": [{"model": "cheap-model", "verdict": "equivalent", "reasons": []}],
                   "apply": {"node_model": "cheap-model",
                             "routing_rule": {"hint": "extract", "tier": "lite", "config_patch": {"version": 2}}}}],
        "saving_per_run": money(50, 3000),
        "notes": []
    });
    let router = StubRouter::start(vec![
        ("savings/plan", 200, plan_answer(&["cheap-model"])),
        ("savings/recommend", 200, advice),
    ]);
    let cheap = FakeModel::with_usage(&[r#"{"total":100}"#], 30);
    let mut env = router_env(&router);
    env.extend(cheap.env());
    let out = graphrt(
        &[
            "savings",
            wf.to_str().unwrap(),
            "--recording",
            recording.to_str().unwrap(),
            "--yes",
            "--input",
            "text=Invoice total 100",
        ],
        &env,
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("switch") && text.contains("move node extract from big-model to cheap-model"), "{text}");
    assert!(text.contains("task hint `extract` -> tier `lite`"), "{text}");

    // The candidate was called once, with its own model name, through the provider of the recording.
    let bodies = cheap.bodies();
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert_eq!(bodies[0]["model"], "cheap-model");

    // The router got the real recording and the candidate's: the original call plus the new one.
    let seen = router.seen();
    let recommend = seen.iter().find(|s| s.path == "savings/recommend").expect("recommend was asked");
    assert_eq!(recommend.body["original"], before);
    let candidate = recommend.body["candidates"][0]["recording"].as_str().unwrap();
    assert_eq!(recommend.body["candidates"][0]["model"], "cheap-model");
    assert!(candidate.starts_with(&before), "the original calls stay, new ones are appended");
    assert!(candidate.contains("\"model\":\"cheap-model\""), "{candidate}");
    // The user's own recording is untouched.
    assert_eq!(std::fs::read_to_string(&recording).unwrap(), before);
}

#[test]
fn savings_runs_nothing_when_no_candidate_fits() {
    let dir = scratch("none");
    let wf = workflow(&dir);
    let recording = record(&dir, &wf);
    let router = StubRouter::start(vec![("savings/plan", 200, plan_answer(&[]))]);
    let cheap = FakeModel::start(&["never"]);
    let mut env = router_env(&router);
    env.extend(cheap.env());
    let out = graphrt(&["savings", wf.to_str().unwrap(), "--recording", recording.to_str().unwrap(), "--yes"], &env);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).contains("nothing to test"), "{}", stdout(&out));
    assert!(cheap.requests().is_empty());
}

#[test]
fn doubtful_answers_show_the_judge_cost_first_and_are_judged_only_with_the_flag() {
    let dir = scratch("judge");
    let wf = workflow(&dir);
    let recording = record(&dir, &wf);
    let doubtful = json!({
        "nodes": [{"node": "extract", "original_model": "big-model", "action": "keep",
                   "summary": "keep node extract on big-model: the answers could not be proven the same without a judge",
                   "saving_per_run": money(0, 0),
                   "results": [{"model": "cheap-model", "verdict": "uncertain", "reasons": ["some names or terms are missing"]}]}],
        "judge": {"model": "judge-model", "max_cost_idr": 500, "max_output_tokens": 120, "cost": span(1, 2, 4),
                  "pairs": [{"id": "extract|cheap-model|0", "node": "extract", "candidate_model": "cheap-model", "prompt": "compare A and B"}],
                  "skipped": 0},
        "saving_per_run": money(0, 0),
        "notes": []
    });
    let settled = json!({
        "nodes": [{"node": "extract", "original_model": "big-model", "action": "switch",
                   "summary": "move node extract from big-model to cheap-model: saves Rp 50 per run, same quality on the recorded run",
                   "saving_per_run": money(50, 3000),
                   "results": [{"model": "cheap-model", "verdict": "equivalent", "judged": true, "reasons": ["judge: same facts"]}]}],
        "saving_per_run": money(50, 3000),
        "notes": []
    });
    let chat = json!({"choices": [{"message": {"role": "assistant", "content": "{\"same\": true, \"reason\": \"same facts\"}"}}]});
    let router = StubRouter::start(vec![
        ("savings/plan", 200, plan_answer(&["cheap-model"])),
        // The first run asks once. The second asks, judges, and asks again.
        ("savings/recommend", 200, doubtful.clone()),
        ("savings/recommend", 200, doubtful.clone()),
        ("savings/recommend", 200, settled),
        ("chat/completions", 200, chat),
    ]);
    let cheap = FakeModel::with_usage(&[r#"{"total":100}"#], 30);
    let mut env = router_env(&router);
    env.extend(cheap.env());
    let wf_arg = wf.to_str().unwrap();
    let rec_arg = recording.to_str().unwrap();

    // Without --judge: the cost is shown, nothing is judged, the answer stays a keep.
    let plain =
        graphrt(&["savings", wf_arg, "--recording", rec_arg, "--yes", "--input", "text=Invoice total 100"], &env);
    assert_eq!(plain.status.code(), Some(0), "{}", stderr(&plain));
    let text = stdout(&plain);
    assert!(text.contains("judging them with judge-model costs Rp 1 - Rp 4"), "{text}");
    assert!(text.contains("add --judge"), "{text}");
    assert!(text.contains("keep"), "{text}");
    assert!(router.seen().iter().all(|s| s.path != "chat/completions"), "nothing was judged");

    // With --judge: the prompt goes to the judge model through the router, capped, and the verdict
    // comes back to the router, which turns the pair into a switch.
    let judged = graphrt(
        &[
            "savings",
            wf_arg,
            "--recording",
            rec_arg,
            "--yes",
            "--judge",
            "--max-judge-cost-idr",
            "300",
            "--input",
            "text=Invoice total 100",
        ],
        &env,
    );
    assert_eq!(judged.status.code(), Some(0), "{}", stderr(&judged));
    let text = stdout(&judged);
    assert!(text.contains("switch") && text.contains("(judged)"), "{text}");
    let seen = router.seen();
    let chat_call = seen.iter().find(|s| s.path == "chat/completions").expect("the judge was called");
    assert_eq!(chat_call.body["model"], "judge-model");
    assert_eq!(chat_call.body["max_tokens"], 120);
    assert_eq!(chat_call.body["temperature"], 0);
    assert_eq!(chat_call.body["messages"][0]["content"], "compare A and B");
    let last = seen.iter().rev().find(|s| s.path == "savings/recommend").unwrap();
    assert_eq!(last.body["judgements"][0]["id"], "extract|cheap-model|0");
    assert_eq!(last.body["judgements"][0]["same"], true);
    assert_eq!(last.body["judge"]["max_cost_idr"], 300);
}

#[test]
fn savings_with_apply_writes_the_switch_into_the_workflow_and_nothing_else() {
    let dir = scratch("apply");
    let wf = workflow(&dir);
    let recording = record(&dir, &wf);
    let before = std::fs::read_to_string(&wf).unwrap();
    let advice = json!({
        "nodes": [{"node": "extract", "original_model": "big-model", "action": "switch",
                   "summary": "move node extract from big-model to cheap-model: saves Rp 50 per run",
                   "saving_per_run": money(50, 3000),
                   "results": [{"model": "cheap-model", "verdict": "equivalent", "reasons": []}],
                   "apply": {"node_model": "cheap-model"}}],
        "saving_per_run": money(50, 3000),
        "notes": []
    });
    let router = StubRouter::start(vec![
        ("savings/plan", 200, plan_answer(&["cheap-model"])),
        ("savings/recommend", 200, advice),
    ]);
    let cheap = FakeModel::with_usage(&[r#"{"total":100}"#], 30);
    let mut env = router_env(&router);
    env.extend(cheap.env());
    let args = [
        "savings",
        wf.to_str().unwrap(),
        "--recording",
        recording.to_str().unwrap(),
        "--yes",
        "--apply",
        "--input",
        "text=Invoice total 100",
    ];
    let out = graphrt(&args, &env);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).contains("applied: node extract now uses openai/cheap-model"), "{}", stdout(&out));
    let after = std::fs::read_to_string(&wf).unwrap();
    assert_eq!(after, before.replace("name: big-model", "name: cheap-model"), "only the model name changes");

    // `--apply` needs the test.
    let refused =
        graphrt(&["savings", wf.to_str().unwrap(), "--recording", recording.to_str().unwrap(), "--apply"], &env);
    assert_ne!(refused.status.code(), Some(0));
}
