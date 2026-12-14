//! A cost budget with model calls in parallel: the items of a parallel
//! `iteration` hold what their calls may cost, so a call that does not fit
//! next to the calls in flight waits for them, the run passes its limit by at
//! most one call, and the items that finished are reported when the budget
//! stops the run.

#![cfg(feature = "parallel-budget")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures::StreamExt;
use futures::future::BoxFuture;
use graphrt_core::Workflow;
use graphrt_core::engine::{Engine, Limits, RunInput};
use graphrt_core::event::{Event, Usage};
use graphrt_core::graph::Graph;
use graphrt_core::node::{Registry, Services};
use graphrt_core::value::Value;
use graphrt_llm::registry::Price;
use graphrt_llm::{ChatDelta, ChatModel, ChatRequest, ChatStream, FinishReason, LlmError, ModelRegistry};
use serde_json::{Value as Json, json};

/// Prompt and answer tokens of every call: 1 000 in and 100 out cost 2 000
/// micro units at [`price`]. The prompt the test sends is a few words, so the
/// estimate before a call is far below it (as for a call with an image).
const PROMPT_TOKENS: u64 = 1_000;
const ANSWER_TOKENS: u64 = 100;
const CALL_COST: u64 = 2_000;

fn price() -> Price {
    Price::new(1.0, 10.0).unwrap()
}

/// A model whose every call takes a while and costs the same; it counts the
/// calls and the most it had at once.
#[derive(Debug, Default)]
struct FixedCost {
    calls: AtomicUsize,
    in_flight: AtomicUsize,
    most_at_once: AtomicUsize,
}

impl ChatModel for FixedCost {
    fn chat(&self, request: ChatRequest) -> BoxFuture<'_, Result<ChatStream, LlmError>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.most_at_once.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(30)).await;
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            let text = request.messages.last().map(graphrt_llm::Message::text).unwrap_or_default();
            let usage = Usage {
                prompt_tokens: PROMPT_TOKENS,
                completion_tokens: ANSWER_TOKENS,
                total_tokens: PROMPT_TOKENS + ANSWER_TOKENS,
                ..Usage::default()
            };
            let deltas = vec![
                Ok(ChatDelta::Text(format!("seen {text}"))),
                Ok(ChatDelta::Usage(usage)),
                Ok(ChatDelta::Finish(FinishReason::Stop)),
            ];
            Ok(Box::pin(futures::stream::iter(deltas)) as ChatStream)
        })
    }
}

/// `iteration` over `items`, `parallel` at once, one `llm` call per item.
fn graph(parallel: usize) -> Arc<Graph> {
    let doc = json!({"graph": {
        "nodes": [
            {"id": "start", "type": "start", "variables": [{"variable": "items", "type": "json"}]},
            {"id": "each", "type": "iteration", "iterator_selector": ["start", "items"],
             "output_selector": ["ask", "text"], "is_parallel": true, "parallel_nums": parallel},
            {"id": "each_start", "type": "iteration-start", "parentId": "each"},
            {"id": "ask", "type": "llm", "parentId": "each",
             "model": {"provider": "fixed", "name": "m", "completion_params": {"max_tokens": 200}},
             "prompt_template": [{"role": "user", "text": "{{#each.item#}}"}]},
            {"id": "end", "type": "end", "outputs": [{"variable": "answers", "value_selector": ["each", "output"]}]}
        ],
        "edges": [
            {"source": "start", "target": "each"},
            {"source": "each_start", "target": "ask"},
            {"source": "each", "target": "end"}
        ]
    }});
    let mut registry = Registry::with_builtins();
    graphrt_llm::register(&mut registry);
    Arc::new(Graph::build(Workflow::from_value(doc).unwrap(), &registry).unwrap())
}

fn engine(model: &Arc<FixedCost>, parallel: usize, max_cost_micros: Option<u64>) -> Engine {
    let mut models = ModelRegistry::default().with("fixed", Arc::clone(model) as Arc<dyn ChatModel>);
    models.set_price("fixed", "m", price());
    let limits = Limits { max_cost_micros, ..Limits::default() };
    Engine::new(graph(parallel)).with_services(Services::new().with(models)).with_limits(limits)
}

fn input(count: usize) -> RunInput {
    let mut input = RunInput::new();
    let items = (0..count).map(|i| Value::from(format!("item {i}")));
    input.inputs.insert("items".into(), Value::array(items));
    input
}

/// The items the `iteration_partial` progress reported, as `(index, output)`.
fn partial_items(events: &[Event]) -> Vec<(i64, Json)> {
    let data = events.iter().find_map(|event| match event {
        Event::NodeProgress { name, data, node_id, .. } if name == "iteration_partial" => {
            assert_eq!(&**node_id, "each");
            Some(data.to_json())
        }
        _ => None,
    });
    let Some(data) = data else { return Vec::new() };
    data["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| (item["index"].as_i64().unwrap(), item["output"].clone()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn parallel_calls_pass_the_cost_budget_by_at_most_one_call_and_keep_the_finished_items() {
    let model = Arc::new(FixedCost::default());
    let budget = 9_000;
    let events: Vec<Event> = engine(&model, 8, Some(budget)).run(input(6)).collect().await;
    let Some(Event::RunFailed { error, error_type, usage, .. }) = events.last() else {
        panic!("expected the budget to stop the run: {:?}", events.last());
    };
    assert_eq!(error_type, "limit_exceeded", "{error}");
    let calls = u64::try_from(model.calls.load(Ordering::SeqCst)).unwrap();
    assert!(usage.cost_micros <= budget + CALL_COST, "overshoot past one call: {} used", usage.cost_micros);
    assert_eq!(usage.cost_micros, calls * CALL_COST, "every call made was paid for");
    // The first call runs alone (its cost is not known before); the next ones in parallel while they fit.
    let most = model.most_at_once.load(Ordering::SeqCst);
    assert!((2..=3).contains(&most), "calls at once: {most}");
    let partial = partial_items(&events);
    assert!(partial.len() >= 4, "finished items kept: {partial:?}");
    for (index, output) in &partial {
        assert_eq!(output, &json!(format!("seen item {index}")));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_budget_that_affords_every_call_keeps_them_parallel() {
    let model = Arc::new(FixedCost::default());
    let events: Vec<Event> = engine(&model, 8, Some(100_000)).run(input(6)).collect().await;
    let Some(Event::RunSucceeded { outputs, usage, .. }) = events.last() else {
        panic!("expected success: {:?}", events.last());
    };
    assert_eq!(outputs["answers"].to_json().as_array().map(Vec::len), Some(6));
    assert_eq!(usage.cost_micros, 6 * CALL_COST);
    // After the first call, the other five run at once.
    assert_eq!(model.most_at_once.load(Ordering::SeqCst), 5);
    assert!(partial_items(&events).is_empty(), "nothing partial in a run that succeeded");
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_budget_nothing_is_held() {
    let model = Arc::new(FixedCost::default());
    let events: Vec<Event> = engine(&model, 8, None).run(input(6)).collect().await;
    assert!(matches!(events.last(), Some(Event::RunSucceeded { .. })), "{:?}", events.last());
    assert_eq!(model.most_at_once.load(Ordering::SeqCst), 6);
}
