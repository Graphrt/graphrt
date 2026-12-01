//! The `rule-check` node in a workflow: the quality checks of a monthly store
//! sales report, written as rules, before the report goes out.

#![cfg(all(feature = "rule-check", feature = "yaml"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;

use futures::StreamExt;
use graphrt_core::Workflow;
use graphrt_core::engine::{Engine, RunInput};
use graphrt_core::event::Event;
use graphrt_core::graph::Graph;
use graphrt_core::node::Registry;
use serde_json::json;

const STORE_REPORT_QC: &str = r#"
version: '1'
graph:
  nodes:
    - id: start
      type: start
      variables:
        - {variable: facts, type: json}
    - id: qc
      type: rule-check
      values: {facts: [start, facts]}
      on_fail: ON_FAIL
      rules:
        - id: few_orders
          when: facts.orders is number and facts.orders < 30
          section: overview
          message: "Only {{ facts.orders }} orders this month: shares are not meaningful."
        - id: revenue_jump
          when: facts.revenue_change is number and facts.revenue_change | abs > 1
          section: overview
          message: "Revenue changed by {{ (facts.revenue_change * 100) | round(2) }}% month over month."
        - id: negative_store_revenue
          for_each: facts.stores
          when: item.revenue is number and item.revenue < 0
          severity: error
          section: "{{ item.name }}"
          message: "{{ item.name }} has negative revenue ({{ item.revenue }}): check the refunds export."
        - id: store_without_target
          for_each: facts.stores
          when: item.target is none
          severity: info
          section: "{{ item.name }}"
          message: "{{ item.name }} has no target this month."
    - id: end
      type: end
      outputs:
        - {variable: passed, value_selector: [qc, passed]}
        - {variable: flags, value_selector: [qc, flags]}
        - {variable: errors, value_selector: [qc, errors]}
        - {variable: warnings, value_selector: [qc, warnings]}
        - {variable: infos, value_selector: [qc, infos]}
        - {variable: notes, value_selector: [qc, notes]}
  edges:
    - {source: start, target: qc}
    - {source: qc, target: end}
"#;

async fn run(on_fail: &str, facts: serde_json::Value) -> Event {
    let workflow = Workflow::from_yaml(&STORE_REPORT_QC.replace("ON_FAIL", on_fail)).expect("valid document");
    let graph = Arc::new(Graph::build(workflow, &Registry::with_builtins()).expect("valid graph"));
    let events: Vec<Event> = Engine::new(graph).run(RunInput::new().input("facts", facts)).collect().await;
    events.last().cloned().expect("a terminal event")
}

fn month() -> serde_json::Value {
    json!({
        "orders": 18,
        "revenue_change": 1.5,
        "stores": [
            {"name": "Kemang", "revenue": 12500, "target": 12000},
            {"name": "Dago", "revenue": -320, "target": 8000},
            {"name": "Sudirman", "revenue": 4100, "target": null}
        ]
    })
}

#[tokio::test]
async fn the_rules_of_a_store_report_raise_their_flags() {
    let Event::RunSucceeded { outputs, .. } = run("output", month()).await else { panic!("the run failed") };
    assert_eq!(outputs["passed"].as_bool(), Some(false));
    assert_eq!(outputs["errors"].as_i64(), Some(1));
    assert_eq!(outputs["warnings"].as_i64(), Some(2));
    assert_eq!(outputs["infos"].as_i64(), Some(1));
    assert_eq!(
        outputs["flags"].to_json(),
        json!([
            {"rule": "few_orders", "severity": "warning", "section": "overview",
             "message": "Only 18 orders this month: shares are not meaningful."},
            {"rule": "revenue_jump", "severity": "warning", "section": "overview",
             "message": "Revenue changed by 150.0% month over month."},
            {"rule": "negative_store_revenue", "severity": "error", "section": "Dago",
             "message": "Dago has negative revenue (-320): check the refunds export."},
            {"rule": "store_without_target", "severity": "info", "section": "Sudirman",
             "message": "Sudirman has no target this month."}
        ])
    );
    assert!(outputs["notes"].to_text().starts_with("- [warning] overview: Only 18 orders"), "{:?}", outputs["notes"]);
}

#[tokio::test]
async fn an_error_flag_stops_the_run_with_on_fail_error() {
    let failed = run("error", month()).await;
    let Event::RunFailed { error, error_type, .. } = failed else { panic!("expected a failed run, got {failed:?}") };
    assert_eq!(error_type, "rule_check");
    assert!(error.contains("negative_store_revenue: Dago has negative revenue (-320)"), "{error}");

    let clean = json!({"orders": 640, "revenue_change": 0.04, "stores": [{"name": "Kemang", "revenue": 12500, "target": 12000}]});
    let Event::RunSucceeded { outputs, .. } = run("error", clean).await else { panic!("a clean month must pass") };
    assert_eq!(outputs["passed"].as_bool(), Some(true));
    assert_eq!(outputs["flags"].to_json(), json!([]));
}
