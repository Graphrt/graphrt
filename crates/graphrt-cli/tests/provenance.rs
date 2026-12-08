//! `examples/provenance/crm-report.yaml` end to end: a model served from recorded responses,
//! the provenance file of the run and `graphrt trace`.
#![cfg(feature = "provenance")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::path::PathBuf;
use std::process::{Command, Output};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn graphrt(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_graphrt")).args(args).current_dir(root()).output().expect("spawn graphrt")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-provenance-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir.join(name)
}

/// Runs the example for `month`; returns the output and the provenance file.
fn report(month: Option<&str>, extra: &[&str], name: &str) -> (Output, PathBuf) {
    let file = temp(name);
    let mut args = vec![
        "run",
        "examples/provenance/crm-report.yaml",
        "--providers",
        "examples/provenance/providers.replay.yaml",
        "--inputs-json",
        "examples/provenance/deals.json",
        "--provenance-out",
        file.to_str().unwrap(),
    ];
    if let Some(month) = month {
        args.extend(["-i", month]);
    }
    args.extend_from_slice(extra);
    (graphrt(&args), file)
}

fn trace(file: &std::path::Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
}

#[test]
fn a_correct_report_has_a_complete_trace() {
    let (out, file) = report(None, &[], "november.json");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(stdout.contains("\"sourced\": true"), "{stdout}");
    assert!(stdout.contains("won 3 deals worth Rp245.5 million."), "markers are stripped: {stdout}");
    assert!(stdout.contains("won_value: Value of the deals won = 245500000 IDR"), "{stdout}");

    let trace = trace(&file);
    assert_eq!(trace["summary"], serde_json::json!({ "facts": 4, "narratives": 1, "problems": 0 }));
    let won_value = trace["facts"].as_array().unwrap().iter().find(|fact| fact["id"] == "won_value").unwrap();
    assert_eq!(won_value["value"], 245_500_000);
    assert_eq!(won_value["source"]["node"], "totals");
    assert_eq!(won_value["source"]["kind"], "code");
    assert_eq!(won_value["source"]["file"], "deals.json");
    assert_eq!(won_value["cited_by"], serde_json::json!(["write"]));
    assert!(won_value["source"]["at"].as_str().unwrap().ends_with('Z'));
}

#[test]
fn invented_figures_are_caught_and_traced_back_to_nothing() {
    let (out, file) = report(Some("month=December 2026"), &[], "december.json");
    assert!(out.status.success(), "flagging does not stop the run: {}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(stdout.contains("\"sourced\": false"), "{stdout}");
    assert!(stdout.contains("18% is not the value of the fact(s) cited"), "{stdout}");

    let trace = trace(&file);
    let unsupported = trace["narratives"][0]["unsupported"].as_array().unwrap();
    let numbers: Vec<&str> = unsupported.iter().filter_map(|item| item["number"].as_str()).collect();
    assert_eq!(numbers, ["300 million", "18%", "7"]);

    let shown = graphrt(&["trace", file.to_str().unwrap()]);
    let shown = text(&shown.stdout);
    assert!(shown.contains("3 figure(s) without a source"), "{shown}");
    let none = graphrt(&["trace", file.to_str().unwrap(), "--number", "18%"]);
    assert_eq!(none.status.code(), Some(2));
    assert!(text(&none.stderr).contains("the figure has no source"), "{}", text(&none.stderr));
}

#[test]
fn trace_follows_one_fact_or_one_figure() {
    let (_, file) = report(None, &[], "lookup.json");
    let file = file.to_str().unwrap();
    let by_id = text(&graphrt(&["trace", file, "won_value"]).stdout);
    assert!(by_id.contains("query \"sum(value) where stage = won\""), "{by_id}");
    assert!(by_id.contains("cited by write"), "{by_id}");
    let by_figure = text(&graphrt(&["trace", file, "--number", "245.5 million"]).stdout);
    assert!(by_figure.starts_with("won_value:"), "{by_figure}");
    let missing = graphrt(&["trace", file, "nope"]);
    assert_eq!(missing.status.code(), Some(2));
}

#[test]
fn a_report_can_stop_the_run_on_a_figure_without_a_source() {
    let workflow = std::fs::read_to_string(root().join("examples/provenance/crm-report.yaml")).unwrap();
    let strict = workflow.replace("on_fail: output  ", "on_fail: error   ");
    assert_ne!(strict, workflow, "the example has an `on_fail: output`");
    let path = temp("strict.yaml");
    std::fs::write(&path, strict).unwrap();
    let args = |month: &'static str| {
        vec![
            "run",
            path.to_str().unwrap(),
            "--providers",
            "examples/provenance/providers.replay.yaml",
            "--inputs-json",
            "examples/provenance/deals.json",
            "-i",
            month,
        ]
    };
    let december = graphrt(&args("month=December 2026"));
    let november = graphrt(&args("month=November 2026"));
    std::fs::remove_file(&path).unwrap();
    assert!(!december.status.success());
    assert!(text(&december.stderr).contains("not the value of the fact(s) cited"), "{}", text(&december.stderr));
    assert!(november.status.success(), "{}", text(&november.stderr));
}

fn stores(extra: &[&str], name: &str) -> (Output, PathBuf) {
    let file = temp(name);
    let mut args = vec![
        "run",
        "examples/provenance/store-report.yaml",
        "--providers",
        "examples/provenance/providers.replay.yaml",
        "--inputs-json",
        "examples/provenance/sales.json",
        "--provenance-out",
        file.to_str().unwrap(),
    ];
    args.extend_from_slice(extra);
    (graphrt(&args), file)
}

#[test]
fn a_table_becomes_facts_and_a_structured_report_carries_no_markers() {
    let (out, file) = stores(&[], "stores.json");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(stdout.contains("\"sourced\": true"), "{stdout}");
    assert!(stdout.contains("Rp182 million from 1,520 orders."), "{stdout}");
    assert!(!stdout.contains("[["), "no marker in the JSON: {stdout}");

    // The trace keeps every cell, the row and column it came from, and who cited it.
    let trace = trace(&file);
    assert_eq!(trace["summary"]["facts"], 6);
    let facts = trace["facts"].as_array().unwrap();
    let braga = facts.iter().find(|fact| fact["id"] == "sales.Braga.orders").unwrap();
    assert_eq!(braga["value"], 810);
    assert_eq!(braga["source"]["row"], 2);
    assert_eq!(braga["source"]["column"], "orders");
    assert_eq!(braga["source"]["file"], "sales.json");
    assert!(braga["cited_by"].as_array().unwrap().iter().any(|node| node == "write"), "{braga}");
    let shown = text(&graphrt(&["trace", file.to_str().unwrap(), "sales.Dago.revenue"]).stdout);
    assert!(shown.contains("row 1, column revenue"), "{shown}");
}

#[test]
fn a_table_over_its_limit_stops_the_run_with_a_message_that_says_what_to_do() {
    let workflow = std::fs::read_to_string(root().join("examples/provenance/store-report.yaml")).unwrap();
    let small = workflow.replace("max: 50", "max: 4");
    assert_ne!(small, workflow);
    let path = temp("small.yaml");
    std::fs::write(&path, small).unwrap();
    let out = graphrt(&[
        "run",
        path.to_str().unwrap(),
        "--providers",
        "examples/provenance/providers.replay.yaml",
        "--inputs-json",
        "examples/provenance/sales.json",
    ]);
    std::fs::remove_file(&path).unwrap();
    assert!(!out.status.success());
    let stderr = text(&out.stderr);
    assert!(stderr.contains("fact_limit") && stderr.contains("more than 4 facts"), "{stderr}");
}
