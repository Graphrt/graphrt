//! `graphrt heal` end to end: a workflow recorded against a local service, the service renames a
//! field, and the fix is proposed by a fake model, proved against the recordings and written only
//! on request.
#![cfg(feature = "heal")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

mod common;
use common::{FakeModel, Reply};

const KEPT_ENV: [&str; 6] = ["PATH", "HOME", "SYSTEMROOT", "WINDIR", "TEMP", "TMP"];

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-heal-{name}-{}", std::process::id()));
    let _fresh = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// What the local service answers: `0` the old field name, `1` the renamed one, `2` a refused key.
struct Service {
    url: String,
    mode: Arc<AtomicUsize>,
}

fn service() -> Service {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/order", listener.local_addr().unwrap());
    let mode = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&mode);
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let Ok(mut socket) = socket else { continue };
            let mut buffer = [0u8; 4096];
            let _read = socket.read(&mut buffer);
            let (status, body) = match seen.load(Ordering::SeqCst) {
                0 => ("200 OK", r#"{"amount": 12.5}"#),
                1 => ("200 OK", r#"{"total_amount": 12.5}"#),
                _ => ("401 Unauthorized", r#"{"error": "invalid api key"}"#),
            };
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _sent = socket.write_all(head.as_bytes()).and_then(|()| socket.write_all(body.as_bytes()));
        }
    });
    Service { url, mode }
}

fn workflow(dir: &Path, url: &str) -> PathBuf {
    let path = dir.join("report.yaml");
    let text = format!(
        r#"version: "1"
name: report
graph:
  nodes:
    - id: start
      type: start
    - id: fetch
      type: http-request
      method: get
      url: "{url}"
    - id: total
      type: code
      code_language: javascript
      code: |
        function main({{ order }}) {{
          return {{ amount: order.amount.toFixed(2) }};
        }}
      variables: [{{ variable: order, value_selector: [fetch, json] }}]
      outputs: {{ amount: {{ type: string }} }}
    - id: answer
      type: answer
      answer: "{{{{#total.amount#}}}}"
  edges:
    - {{ source: start, target: fetch }}
    - {{ source: fetch, target: total }}
    - {{ source: total, target: answer }}
"#
    );
    std::fs::write(&path, text).unwrap();
    path
}

fn graphrt(subcommand: &str, workflow: &Path, args: &[&str], env: &[(String, String)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_graphrt"))
        .arg(subcommand)
        .arg(workflow)
        .args(["--no-default-plugins", "--no-config", "--allow-private-network"])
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

fn answer(fix: &str, explanation: &str, find: &str) -> Reply {
    Reply::text(&serde_json::json!({"explanation": explanation, "edits": [{"find": find, "replace": fix}]}).to_string())
}

const OLD: &str = "order.amount.toFixed(2)";

fn proposals() -> FakeModel {
    FakeModel::script(vec![
        // Fixes today's run and breaks the earlier one.
        answer("order.total_amount.toFixed(2)", "The field is now `total_amount`.", OLD),
        // Reads both names.
        answer("(order.total_amount ?? order.amount).toFixed(2)", "Read the new name, keep the old one.", OLD),
    ])
}

#[test]
fn a_renamed_field_is_fixed_with_a_diff_proved_against_the_failed_and_the_earlier_run() {
    let dir = scratch("rename");
    let service = service();
    let wf = workflow(&dir, &service.url);
    let good = dir.join("june.jsonl");
    let bad = dir.join("today.jsonl");

    let recorded = graphrt("run", &wf, &["--record", good.to_str().unwrap()], &[]);
    assert_eq!(recorded.status.code(), Some(0), "{}", stderr(&recorded));
    service.mode.store(1, Ordering::SeqCst);
    let failed = graphrt("run", &wf, &["--record", bad.to_str().unwrap()], &[]);
    assert_eq!(failed.status.code(), Some(1), "{}", stdout(&failed));

    let before = std::fs::read_to_string(&wf).unwrap();
    let model = proposals();
    let args = [
        "--recording",
        bad.to_str().unwrap(),
        "--also",
        good.to_str().unwrap(),
        "--propose-model",
        "openai/gpt-4o-mini",
    ];
    let healed = graphrt("heal", &wf, &args, &model.env());
    let (out, err) = (stdout(&healed), stderr(&healed));
    assert_eq!(healed.status.code(), Some(0), "{out}\n{err}");
    assert!(out.contains("Node `total` (code) failed"), "{out}");
    assert!(out.contains("Proved against 2 recorded run(s)"), "{out}");
    assert!(out.contains("-          return { amount: order.amount.toFixed(2) };"), "{out}");
    assert!(out.contains("+          return { amount: (order.total_amount ?? order.amount).toFixed(2) };"), "{out}");
    assert_eq!(model.requests().len(), 2, "the first proposal broke the earlier run, the second passed");
    assert_eq!(std::fs::read_to_string(&wf).unwrap(), before, "nothing is written without approval");

    // Approved: the file is written, and the fixed workflow finishes both recorded runs.
    let model = proposals();
    let applied = graphrt("heal", &wf, &[args.as_slice(), &["--apply"]].concat(), &model.env());
    assert_eq!(applied.status.code(), Some(0), "{}\n{}", stdout(&applied), stderr(&applied));
    let after = std::fs::read_to_string(&wf).unwrap();
    assert!(after.contains("(order.total_amount ?? order.amount).toFixed(2)"), "{after}");
    // The fixed workflow now works against the service with either field name.
    for mode in [1, 0] {
        service.mode.store(mode, Ordering::SeqCst);
        let ran = graphrt("run", &wf, &[], &[]);
        assert_eq!(ran.status.code(), Some(0), "{}", stderr(&ran));
        assert!(stdout(&ran).contains("12.50"), "{}", stdout(&ran));
    }
}

#[test]
fn a_refused_key_gets_no_proposal_and_no_model_is_asked() {
    let dir = scratch("credentials");
    let service = service();
    service.mode.store(2, Ordering::SeqCst);
    let wf = workflow(&dir, &service.url);
    let bad = dir.join("today.jsonl");
    let failed = graphrt("run", &wf, &["--record", bad.to_str().unwrap()], &[]);
    assert_eq!(failed.status.code(), Some(1));

    let model = FakeModel::start(&[]);
    let healed = graphrt(
        "heal",
        &wf,
        &["--recording", bad.to_str().unwrap(), "--propose-model", "openai/gpt-4o-mini"],
        &model.env(),
    );
    let out = stdout(&healed);
    assert_eq!(healed.status.code(), Some(1), "{out}\n{}", stderr(&healed));
    assert!(out.contains("No fix is proposed") && out.contains("credential"), "{out}");
    assert!(model.requests().is_empty());
}

#[test]
fn a_workflow_that_finishes_has_nothing_to_heal() {
    let dir = scratch("fine");
    let service = service();
    let wf = workflow(&dir, &service.url);
    let good = dir.join("june.jsonl");
    assert_eq!(graphrt("run", &wf, &["--record", good.to_str().unwrap()], &[]).status.code(), Some(0));
    let healed = graphrt("heal", &wf, &["--recording", good.to_str().unwrap()], &[]);
    assert_eq!(healed.status.code(), Some(0), "{}", stderr(&healed));
    assert!(stdout(&healed).contains("Nothing to heal"));
}

/// A graphrt-router that answers every `POST /v1/estimate` with these prices (the high end, in
/// rupiah) of a million input tokens and a million output tokens.
#[cfg(feature = "cost")]
fn price_router(input_idr: u64, output_idr: u64) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let Ok(mut socket) = socket else { continue };
            let mut buffer = [0u8; 8192];
            let _read = socket.read(&mut buffer);
            let cost = |idr: u64| serde_json::json!({"high": {"idr": idr, "usd_micro": 1}});
            let body = serde_json::json!({"basis": "declared", "calls": [
                {"node": "input", "cost": cost(input_idr)}, {"node": "output", "cost": cost(output_idr)}
            ]})
            .to_string();
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _sent = socket.write_all(head.as_bytes()).and_then(|()| socket.write_all(body.as_bytes()));
        }
    });
    url
}

#[cfg(feature = "cost")]
#[test]
fn a_cost_limit_in_rupiah_becomes_tokens_at_the_dearer_price_and_stops_the_healing() {
    let dir = scratch("rupiah");
    let service = service();
    let wf = workflow(&dir, &service.url);
    let (good, bad) = (dir.join("june.jsonl"), dir.join("today.jsonl"));
    let recorded = graphrt("run", &wf, &["--record", good.to_str().unwrap()], &[]);
    assert_eq!(recorded.status.code(), Some(0), "{}", stderr(&recorded));
    service.mode.store(1, Ordering::SeqCst);
    let failed = graphrt("run", &wf, &["--record", bad.to_str().unwrap()], &[]);
    assert_eq!(failed.status.code(), Some(1), "{}", stdout(&failed));
    let router = price_router(2_500, 10_000);
    // The first proposal breaks the earlier run, so a second one would be asked for.
    let base = [
        "--recording",
        bad.to_str().unwrap(),
        "--also",
        good.to_str().unwrap(),
        "--propose-model",
        "openai/gpt-4o-mini",
        "--router-url",
        &router,
    ];

    // Rp 1 at Rp 10,000 per million output tokens: 100 tokens, used up by the first proposal.
    let model = proposals();
    let healed = graphrt("heal", &wf, &[base.as_slice(), &["--max-cost-idr", "1"]].concat(), &model.env());
    let (out, err) = (stdout(&healed), stderr(&healed));
    assert!(err.contains("cost limit Rp 1: about 100 tokens of openai/gpt-4o-mini"), "{err}");
    assert!(out.contains("budget (100) is used up"), "{out}\n{err}");
    assert_eq!(model.requests().len(), 1, "the budget stopped the second proposal");

    // A limit that buys nothing calls no model.
    let model = proposals();
    let refused = graphrt("heal", &wf, &[base.as_slice(), &["--max-cost-idr", "0"]].concat(), &model.env());
    assert_ne!(refused.status.code(), Some(0));
    assert!(stderr(&refused).contains("buys no token"), "{}", stderr(&refused));
    assert!(model.requests().is_empty());
}
