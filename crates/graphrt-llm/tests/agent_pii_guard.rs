//! `pii_guard` of the `agent` node: every turn is checked before the model reads it, so personal
//! data in the question stops the loop before the first call and personal data in the result of
//! a tool stops it before the next one.

#![cfg(all(feature = "mock", feature = "pii-guard"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;

use futures::StreamExt;
use graphrt_core::Workflow;
use graphrt_core::engine::{Engine, RunInput};
use graphrt_core::event::Event;
use graphrt_core::graph::Graph;
use graphrt_core::node::{Registry, Services};
use graphrt_core::tool::{ToolCallContext, ToolError, ToolOutput, ToolRegistry, ToolRuntime, ToolSpec};
use graphrt_core::value::Value;
use graphrt_llm::ModelRegistry;
use graphrt_llm::mock::MockModel;
use serde_json::{Value as Json, json};

// Invented personal data.
const EMAIL: &str = "budi.santoso@example.com";

/// `customer` answers with an email address, `stock` with none.
#[derive(Debug)]
struct Crm;

impl ToolRuntime for Crm {
    fn list(&self) -> futures::future::BoxFuture<'_, Result<Vec<ToolSpec>, ToolError>> {
        let spec = |name: &str| ToolSpec {
            name: name.into(),
            description: name.into(),
            parameters: json!({"type": "object"}),
            effects: Vec::new(),
        };
        Box::pin(async move { Ok(vec![spec("customer"), spec("stock")]) })
    }

    fn call<'a>(
        &'a self,
        name: &'a str,
        _: Json,
        _: &'a ToolCallContext,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            Ok(ToolOutput::text(if name == "customer" { format!("Budi, {EMAIL}") } else { "12 in stock".to_owned() }))
        })
    }
}

/// A document whose guard is set once, at the top: the agent has no setting of its own.
fn engine(document_guard: &str, model: &Arc<MockModel>) -> Engine {
    let doc = json!({
        "pii_guard": document_guard,
        "graph": {
            "nodes": [
                {"id": "start", "type": "start"},
                {"id": "agent", "type": "agent", "model": {"provider": "mock", "name": "m"},
                 "query": "{{#sys.query#}}", "tools": ["crm/customer", "crm/stock"]},
                {"id": "end", "type": "end", "outputs": [{"variable": "text", "value_selector": ["agent", "text"]}]}
            ],
            "edges": [{"source": "start", "target": "agent"}, {"source": "agent", "target": "end"}]
        }
    });
    let mut registry = Registry::with_builtins();
    graphrt_llm::register(&mut registry);
    let graph = Arc::new(Graph::build(Workflow::from_value(doc).unwrap(), &registry).unwrap());
    let mut tools = ToolRegistry::new();
    tools.add("crm", Arc::new(Crm) as Arc<dyn ToolRuntime>);
    let models = ModelRegistry::default().with("mock", Arc::clone(model) as Arc<dyn graphrt_llm::ChatModel>);
    Engine::new(graph).with_services(Services::new().with(models).with(tools))
}

async fn run(engine: &Engine, query: &str) -> Vec<Event> {
    let mut input = RunInput::new();
    input.sys.insert("query".into(), Value::from(query));
    engine.run(input).collect().await
}

fn failure(events: &[Event]) -> String {
    match events.last() {
        Some(Event::RunFailed { error, .. }) => format!("{error:?}"),
        other => panic!("expected a failed run, got {other:?}"),
    }
}

#[tokio::test]
async fn personal_data_in_the_question_stops_the_agent_before_its_first_call() {
    let model = Arc::new(MockModel::new(vec![MockModel::text("never")]));
    let events = run(&engine("block", &model), &format!("Write to {EMAIL}")).await;
    let error = failure(&events);
    assert!(error.contains("pii_detected") && error.contains("1 email"), "{error}");
    assert!(model.requests().is_empty(), "nothing was sent to the model");
    let everything = format!("{events:?}");
    assert!(!everything.contains(EMAIL) && !everything.contains("budi"), "the value leaked: {everything}");
}

#[tokio::test]
async fn personal_data_in_a_tool_result_stops_the_agent_before_the_model_reads_it() {
    let model = Arc::new(MockModel::new(vec![
        MockModel::tool_calls(&[("c1", "stock", "{}")]),
        MockModel::tool_calls(&[("c2", "customer", "{}")]),
        MockModel::text("never"),
    ]));
    let events = run(&engine("block", &model), "Who ordered the last chair?").await;
    let error = failure(&events);
    assert!(error.contains("pii_detected") && error.contains("1 email") && error.contains("(tool)"), "{error}");
    // The question and the result of `stock` were sent. The result of `customer` never was.
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    assert!(!format!("{requests:?}").contains(EMAIL));
    assert!(!error.contains(EMAIL), "the error names no value: {error}");
}

#[tokio::test]
async fn warn_lets_the_agent_finish_and_says_what_it_sent() {
    let model =
        Arc::new(MockModel::new(vec![MockModel::tool_calls(&[("c1", "customer", "{}")]), MockModel::text("Budi did")]));
    let events = run(&engine("warn", &model), "Who ordered the last chair?").await;
    assert!(matches!(events.last(), Some(Event::RunSucceeded { .. })), "{:?}", events.last());
    assert_eq!(model.requests().len(), 2);
    let warned = events.iter().any(|event| {
        let text = format!("{event:?}");
        text.contains("pii_guard: the model input holds") && text.contains("1 email (message 3 (tool))")
    });
    assert!(warned, "{events:?}");
}

#[tokio::test]
async fn without_a_guard_nothing_is_checked() {
    let model = Arc::new(MockModel::new(vec![MockModel::text("sent")]));
    let events = run(&engine("off", &model), &format!("Write to {EMAIL}")).await;
    assert!(matches!(events.last(), Some(Event::RunSucceeded { .. })));
    assert!(!format!("{events:?}").contains("pii_guard"));
}
