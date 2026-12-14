//! The `assert` node in a workflow: a gate between the analytics export and the
//! report, that stops the run with the author's message and the value it saw.

#![cfg(all(feature = "assert", feature = "yaml"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;

use futures::StreamExt;
use graphrt_core::Workflow;
use graphrt_core::engine::{Engine, RunInput};
use graphrt_core::event::Event;
use graphrt_core::graph::Graph;
use graphrt_core::node::Registry;
use serde_json::json;

const GATE: &str = r#"
version: '1'
graph:
  nodes:
    - id: start
      type: start
      variables:
        - {variable: facts, type: json}
    - id: gate
      type: assert
      values: {facts: [start, facts]}
      checks:
        - id: has_rows
          that: facts.rows | length > 0
          message: "analytics returned no rows for {{ facts.month }}"
          actual: facts.rows | length
        - id: positive_total
          that: facts.total > 0
          message: "the total must be positive"
    - id: end
      type: end
      outputs:
        - {variable: checked, value_selector: [gate, checked]}
        - {variable: results, value_selector: [gate, results]}
        - {variable: notes, value_selector: [gate, notes]}
  edges:
    - {source: start, target: gate}
    - {source: gate, target: end}
"#;

async fn run(facts: serde_json::Value) -> Event {
    let workflow = Workflow::from_yaml(GATE).expect("valid document");
    let graph = Arc::new(Graph::build(workflow, &Registry::with_builtins()).expect("valid graph"));
    let events: Vec<Event> = Engine::new(graph).run(RunInput::new().input("facts", facts)).collect().await;
    events.last().cloned().expect("a terminal event")
}

#[tokio::test]
async fn a_run_that_holds_every_check_reaches_the_next_node_with_the_summary() {
    let Event::RunSucceeded { outputs, .. } = run(json!({"month": "May", "rows": [1], "total": 9})).await else {
        panic!("the run failed");
    };
    assert_eq!(outputs["checked"].to_json(), json!(2));
    assert_eq!(
        outputs["results"].to_json()[0],
        json!({"id": "has_rows", "that": "facts.rows | length > 0", "passed": true})
    );
    assert!(outputs["notes"].to_text().contains("- positive_total: facts.total > 0"));
}

#[tokio::test]
async fn a_failed_check_fails_the_run_with_the_message_and_the_value() {
    let Event::RunFailed { error, error_type, .. } = run(json!({"month": "May", "rows": [], "total": 9})).await else {
        panic!("expected a failed run");
    };
    assert_eq!(error_type, "assertion_failed");
    assert!(
        error.contains("[has_rows] analytics returned no rows for May (actual: facts.rows | length = 0)"),
        "{error}"
    );
    assert!(!error.contains("positive_total"), "{error}");
}
