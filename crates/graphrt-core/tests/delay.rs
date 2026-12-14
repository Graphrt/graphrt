//! The `delay` node in a workflow: a pause between the items of a loop, set by
//! the inputs of the run, and a wait that its timeout cuts short.

#![cfg(all(feature = "delay", feature = "yaml", feature = "tokio"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;
use std::time::Instant;

use futures::StreamExt;
use graphrt_core::Workflow;
use graphrt_core::engine::{Engine, RunInput};
use graphrt_core::event::Event;
use graphrt_core::graph::Graph;
use graphrt_core::node::Registry;
use serde_json::json;

const PAUSE_BETWEEN_ITEMS: &str = r#"
version: '1'
graph:
  nodes:
    - id: start
      type: start
      variables:
        - {variable: items, type: json}
        - {variable: shortest, type: number}
        - {variable: longest, type: number}
    - {id: each, type: iteration, iterator_selector: [start, items], output_selector: [pause, waited_ms], is_parallel: false}
    - {id: each_start, type: iteration-start, parent: each}
    - id: pause
      type: delay
      parent: each
      min_seconds: "{{#start.shortest#}}"
      max_seconds: "{{#start.longest#}}"
    - id: end
      type: end
      outputs:
        - {variable: waits, value_selector: [each, output]}
  edges:
    - {source: start, target: each}
    - {source: each_start, target: pause}
    - {source: each, target: end}
"#;

const TOO_LONG: &str = r#"
version: '1'
graph:
  nodes:
    - {id: start, type: start}
    - {id: pause, type: delay, seconds: 30, timeout_ms: 50}
    - {id: end, type: end}
  edges:
    - {source: start, target: pause}
    - {source: pause, target: end}
"#;

async fn run(yaml: &str, input: RunInput) -> Event {
    let workflow = Workflow::from_yaml(yaml).expect("valid document");
    let graph = Arc::new(Graph::build(workflow, &Registry::with_builtins()).expect("valid graph"));
    let events: Vec<Event> = Engine::new(graph).run(input).collect().await;
    events.last().cloned().expect("a terminal event")
}

#[tokio::test]
async fn each_item_of_a_loop_waits_between_the_bounds_the_run_gave() {
    let started = Instant::now();
    let input = RunInput::new().input("items", json!(["a", "b", "c"])).input("shortest", 0.05).input("longest", 0.1);
    let Event::RunSucceeded { outputs, .. } = run(PAUSE_BETWEEN_ITEMS, input).await else {
        panic!("the run failed");
    };
    let waits: Vec<i64> = outputs["waits"].to_json().as_array().unwrap().iter().map(|w| w.as_i64().unwrap()).collect();
    assert_eq!(waits.len(), 3);
    assert!(waits.iter().all(|wait| (50..=100).contains(wait)), "{waits:?}");
    let total: i64 = waits.iter().sum();
    assert!(started.elapsed().as_millis() >= u128::try_from(total).unwrap(), "the run really waited {total} ms");
}

#[tokio::test]
async fn a_wait_longer_than_the_timeout_of_the_node_fails_as_a_timeout() {
    let started = Instant::now();
    let Event::RunFailed { error_type, .. } = run(TOO_LONG, RunInput::new()).await else {
        panic!("expected a failed run");
    };
    assert_eq!(error_type, "timeout");
    assert!(started.elapsed().as_secs() < 10);
}

#[test]
fn a_written_wait_that_cannot_work_is_refused_with_the_document() {
    let workflow = Workflow::from_yaml(&TOO_LONG.replace("seconds: 30", "seconds: -3")).expect("valid document");
    let error = Graph::build(workflow, &Registry::with_builtins()).expect_err("refused");
    assert!(format!("{error:?}").contains("zero or more seconds"), "{error:?}");
}

#[tokio::test]
async fn cancelling_the_run_ends_the_wait_at_once() {
    let workflow =
        Workflow::from_yaml(&TOO_LONG.replace("timeout_ms: 50", "timeout_ms: 3600000")).expect("valid document");
    let graph = Arc::new(Graph::build(workflow, &Registry::with_builtins()).expect("valid graph"));
    let mut stream = Engine::new(graph).run(RunInput::new());
    let handle = stream.handle();
    let started = Instant::now();
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        if matches!(&event, Event::NodeStarted { node_id, .. } if node_id.as_ref() == "pause") {
            handle.abort("user cancelled");
        }
        events.push(event);
    }
    assert!(started.elapsed().as_secs() < 5, "the 30 s wait was not cut short");
    assert!(matches!(events.last(), Some(Event::RunAborted { reason, .. }) if reason == "user cancelled"));
    assert!(!events.iter().any(|e| matches!(e, Event::NodeSucceeded { node_id, .. } if node_id.as_ref() == "pause")));
}
