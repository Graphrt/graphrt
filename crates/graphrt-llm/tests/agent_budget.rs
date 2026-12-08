//! Token and cost budgets of a run and checkpoints of the agent loop: a retry
//! or a resumed preempt goes on from the last turn, a call that was cut is
//! not repeated unless it is safe to, and the budget ends a loop with an answer.

#![cfg(feature = "mock")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use graphrt_core::Workflow;
use graphrt_core::engine::{Engine, Limits, RunInput};
use graphrt_core::event::Event;
use graphrt_core::graph::Graph;
use graphrt_core::node::{Registry, Services};
use graphrt_core::snapshot::Snapshot;
use graphrt_core::tool::{ToolCallContext, ToolError, ToolOutput, ToolRegistry, ToolRuntime, ToolSpec};
use graphrt_core::value::Value;
use graphrt_llm::mock::MockModel;
use graphrt_llm::registry::Price;
use graphrt_llm::{LlmError, ModelRegistry};
use indexmap::IndexMap;
use serde_json::{Value as Json, json};

/// Tools that record each call with its idempotency key. `slow` hangs on its
/// first call (until the attempt is cut), then answers at once.
#[derive(Debug, Default)]
struct Recorder {
    calls: Mutex<Vec<(String, Option<String>)>>,
    slow_calls: AtomicUsize,
    /// What the run's cost budget left, as each call of `paid` saw it.
    remaining: Mutex<Vec<Option<u64>>>,
}

impl ToolRuntime for Recorder {
    fn list(&self) -> futures::future::BoxFuture<'_, Result<Vec<ToolSpec>, ToolError>> {
        let spec = |name: &str| ToolSpec {
            name: name.into(),
            description: name.into(),
            parameters: json!({"type": "object"}),
            effects: Vec::new(),
        };
        Box::pin(async move { Ok(vec![spec("send"), spec("lookup"), spec("slow"), spec("paid"), spec("refused")]) })
    }

    fn call<'a>(
        &'a self,
        name: &'a str,
        _: Json,
        context: &'a ToolCallContext,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push((name.to_owned(), context.idempotency_key.clone()));
            if name == "slow" && self.slow_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                futures::future::pending::<()>().await;
            }
            if name == "paid" {
                self.remaining.lock().unwrap().push(context.remaining_cost_micros);
                return Ok(ToolOutput { cost_micros: 2_500, ..ToolOutput::text("paid done") });
            }
            #[cfg(feature = "image-prices")]
            if name == "refused" {
                return Ok(ToolOutput::typed_error("limit_exceeded", "the run's cost budget does not afford it"));
            }
            Ok(ToolOutput::text(format!("{name} done")))
        })
    }
}

impl Recorder {
    fn names(&self) -> Vec<String> {
        self.calls.lock().unwrap().iter().map(|(name, _)| name.clone()).collect()
    }
}

struct Setup {
    model: Arc<MockModel>,
    tools: Arc<Recorder>,
}

fn setup(script: Vec<Vec<graphrt_llm::ChatDelta>>) -> Setup {
    Setup { model: Arc::new(MockModel::new(script)), tools: Arc::default() }
}

fn graph(agent_extra: Json) -> Arc<Graph> {
    let mut agent = json!({"id": "agent", "type": "agent", "model": {"provider": "mock", "name": "m"},
        "query": "{{#sys.query#}}", "tools": ["box/send", "box/lookup", "box/slow"]});
    if let (Some(agent), Json::Object(extra)) = (agent.as_object_mut(), agent_extra) {
        agent.extend(extra);
    }
    let doc = json!({"graph": {
        "nodes": [
            {"id": "start", "type": "start"},
            agent,
            {"id": "end", "type": "end", "outputs": [
                {"variable": "text", "value_selector": ["agent", "text"]},
                {"variable": "stopped", "value_selector": ["agent", "stopped_reason"]}
            ]}
        ],
        "edges": [{"source": "start", "target": "agent"}, {"source": "agent", "target": "end"}]
    }});
    let mut registry = Registry::with_builtins();
    graphrt_llm::register(&mut registry);
    Arc::new(Graph::build(Workflow::from_value(doc).unwrap(), &registry).unwrap())
}

fn engine(s: &Setup, graph: Arc<Graph>, limits: Limits, models: Option<ModelRegistry>) -> Engine {
    let mut tools = ToolRegistry::new();
    tools.add("box", Arc::clone(&s.tools) as Arc<dyn ToolRuntime>);
    let models = models.unwrap_or_default().with("mock", s.model.clone());
    Engine::new(graph).with_services(Services::new().with(models).with(tools)).with_limits(limits)
}

fn query(text: &str) -> RunInput {
    let mut input = RunInput::new();
    input.sys.insert("query".into(), Value::from(text));
    input
}

async fn run(engine: &Engine, input: RunInput) -> Vec<Event> {
    engine.run(input).collect().await
}

fn outputs(events: &[Event]) -> Json {
    match events.last() {
        Some(Event::RunSucceeded { outputs, .. }) => {
            Json::Object(outputs.iter().map(|(k, v)| (k.clone(), v.to_json())).collect())
        }
        other => panic!("expected success, got {other:?}"),
    }
}

fn tool_results(request: &graphrt_llm::ChatRequest) -> Vec<String> {
    request.messages.iter().filter(|m| m.role == graphrt_llm::Role::Tool).map(|m| m.text()).collect()
}

/// A response whose usage is `prompt` in and `completion` out, as a real model reports it.
fn with_usage(mut deltas: Vec<graphrt_llm::ChatDelta>, prompt: u64, completion: u64) -> Vec<graphrt_llm::ChatDelta> {
    for delta in &mut deltas {
        if let graphrt_llm::ChatDelta::Usage(usage) = delta {
            *usage = graphrt_core::event::Usage {
                prompt_tokens: prompt,
                completion_tokens: completion,
                total_tokens: prompt + completion,
                cost_micros: 0,
                ..Default::default()
            };
        }
    }
    deltas
}

fn tool_turn(id: &str, name: &str) -> Vec<graphrt_llm::ChatDelta> {
    with_usage(MockModel::tool_calls(&[(id, name, "{}")]), 100, 100)
}

fn text_turn(text: &str) -> Vec<graphrt_llm::ChatDelta> {
    with_usage(MockModel::text(text), 100, 100)
}

fn rate_limited() -> LlmError {
    LlmError::RateLimit { message: "slow down".into(), retry_after_ms: Some(0) }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retry_after_a_model_error_goes_on_from_the_last_turn() {
    let s =
        setup(vec![MockModel::tool_calls(&[("c1", "send", "{}")]), MockModel::tool_calls(&[("c2", "lookup", "{}")])]);
    s.model.push_error(rate_limited());
    s.model.push(MockModel::text("done"));
    let g = graph(json!({"retry": {"max_retries": 1, "interval_ms": 0}}));
    let events = run(&engine(&s, g, Limits::default(), None), query("go")).await;
    assert_eq!(outputs(&events)["text"], "done");
    // Turns 1 and 2, the failed turn 3 and turn 3 again: a fresh loop would ask 6 times.
    assert_eq!(s.model.requests().len(), 4);
    assert_eq!(s.tools.names(), ["send", "lookup"], "no tool ran twice");
    let last = s.model.requests().pop().unwrap();
    assert_eq!(tool_results(&last), ["send done", "lookup done"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_cut_by_a_timeout_is_not_repeated_unless_it_is_safe_to() {
    for (safe, expected_calls, result) in [
        (
            json!([]),
            vec!["slow"],
            "interrupted: this call was started and its outcome is unknown. It was not repeated.",
        ),
        (json!(["box/slow"]), vec!["slow", "slow"], "slow done"),
    ] {
        let s = setup(vec![MockModel::tool_calls(&[("c1", "slow", "{}")]), MockModel::text("answered")]);
        let g =
            graph(json!({"retry": {"max_retries": 1, "interval_ms": 0}, "timeout_ms": 200, "retry_safe_tools": safe}));
        let events = run(&engine(&s, g, Limits::default(), None), query("go")).await;
        assert_eq!(outputs(&events)["text"], "answered");
        assert_eq!(s.tools.names(), expected_calls);
        assert_eq!(s.model.requests().len(), 2, "the model turn was not asked again");
        assert_eq!(tool_results(&s.model.requests()[1]), [result]);
        // Every attempt of one call has the same idempotency key.
        let keys: Vec<Option<String>> = s.tools.calls.lock().unwrap().iter().map(|(_, key)| key.clone()).collect();
        assert!(keys.iter().all(|k| k.as_ref().is_some_and(|k| k.ends_with(":c1"))), "{keys:?}");
        assert!(keys.windows(2).all(|w| w[0] == w[1]), "{keys:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_preempted_loop_resumes_at_its_last_turn() {
    let s = setup(vec![
        MockModel::tool_calls(&[("c1", "send", "{}")]),
        MockModel::tool_calls(&[("c2", "slow", "{}")]),
        MockModel::text("finished"),
    ]);
    let engine = engine(&s, graph(json!({})), Limits::default(), None);
    let mut stream = engine.run(query("go"));
    let handle = stream.handle();
    let mut events = Vec::new();
    let mut asked = false;
    while let Some(event) = stream.next().await {
        if !asked && s.tools.slow_calls.load(Ordering::SeqCst) > 0 {
            asked = true;
            handle.preempt("drain");
        }
        if !asked && matches!(&event, Event::NodeProgress { name, .. } if name == "tool_call") {
            let handle = handle.clone();
            let tools = Arc::clone(&s.tools);
            tokio::spawn(async move {
                while tools.slow_calls.load(Ordering::SeqCst) == 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                handle.preempt("drain");
            });
        }
        events.push(event);
    }
    let snapshot = match events.last() {
        Some(Event::RunPaused { snapshot, .. }) => Snapshot::from_json(&snapshot.to_json().unwrap()).unwrap(),
        other => panic!("expected a pause, got {other:?}"),
    };
    assert!(snapshot.root.nodes["agent"].checkpoint.is_some());
    assert_eq!(snapshot.budget.tokens, 4, "two turns charged");
    let events = run(&engine, RunInput::new().resume(snapshot, IndexMap::new())).await;
    assert_eq!(outputs(&events)["text"], "finished");
    assert_eq!(s.model.requests().len(), 3, "no turn was asked twice");
    assert_eq!(s.tools.names(), ["send", "slow"], "send ran once, the cut slow call was not repeated");
    assert!(events.iter().any(|e| matches!(e, Event::NodeProgress { name, .. } if name == "checkpoint_restored")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_budget_ends_the_loop_with_an_answer() {
    let s = setup(vec![tool_turn("c1", "lookup"), tool_turn("c2", "lookup"), text_turn("from what I have")]);
    // Turns use 200 tokens each: after one turn, 300 left do not afford a tool turn and an answer.
    let limits = Limits { max_total_tokens: Some(500), ..Limits::default() };
    let events = run(&engine(&s, graph(json!({})), limits, None), query("go")).await;
    let out = outputs(&events);
    assert_eq!(out["stopped"], "budget");
    assert_eq!(s.model.requests().len(), 2);
    assert!(s.model.requests()[1].tool_choice == Some(graphrt_llm::ToolChoice::None), "the last turn calls no tool");
    // A run without room for even one turn fails at the limit.
    let s = setup(vec![MockModel::tool_calls(&[("c1", "lookup", "{}")]), MockModel::text("never")]);
    let limits = Limits { max_total_tokens: Some(1), ..Limits::default() };
    let events = run(&engine(&s, graph(json!({})), limits, None), query("go")).await;
    assert!(
        matches!(events.last(), Some(Event::RunFailed { error_type, .. }) if error_type == "limit_exceeded"),
        "{:?}",
        events.last()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cost_follows_the_prices_and_the_counters_survive_an_approval() {
    let s = setup(vec![tool_turn("c1", "send"), tool_turn("c2", "lookup"), text_turn("done")]);
    // 100 prompt and 100 completion tokens per turn: 1 000 + 3 000 micro units.
    let mut prices = ModelRegistry::new();
    prices.set_price("mock", "m", Price::new(10.0, 30.0).unwrap());
    // 4 000 a turn: after the approval, 7 000 left do not afford a tool turn
    // and an answer, so turn 2 answers. A counter reset would let it call `lookup`.
    let limits = Limits { max_cost_micros: Some(11_000), ..Limits::default() };
    let g = graph(json!({"require_approval": ["box/send"]}));
    let engine = engine(&s, g, limits, Some(prices));
    let events = run(&engine, query("go")).await;
    let snapshot = match events.last() {
        Some(Event::RunPaused { snapshot, .. }) => Snapshot::from_json(&snapshot.to_json().unwrap()).unwrap(),
        other => panic!("expected a pause, got {other:?}"),
    };
    assert_eq!(snapshot.budget.cost_micros, 4_000);
    let mut approve = IndexMap::new();
    approve.insert("agent".to_owned(), Value::from_json(json!({"approved": true})));
    let events = run(&engine, RunInput::new().resume(snapshot, approve)).await;
    let usage = match events.last() {
        Some(Event::RunSucceeded { usage, .. }) => *usage,
        other => panic!("expected success, got {other:?}"),
    };
    assert_eq!(usage.total_tokens, 400, "two turns");
    assert_eq!(outputs(&events)["stopped"], "budget");
    // A tighter budget: the third turn would pass 8 000.
    let s = setup(vec![tool_turn("c1", "lookup"), tool_turn("c2", "lookup"), text_turn("done")]);
    let mut prices = ModelRegistry::new();
    prices.set_price("mock", "m", Price::new(10.0, 30.0).unwrap());
    let limits = Limits { max_cost_micros: Some(8_500), ..Limits::default() };
    let events = run(&engine_for_cost(&s, limits, prices), query("go")).await;
    assert_eq!(outputs(&events)["stopped"], "budget");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_priced_tool_is_charged_and_learns_what_the_budget_leaves() {
    let s = setup(vec![tool_turn("c1", "paid"), text_turn("done")]);
    // 4 000 micro units a turn, 2 500 for the tool.
    let mut prices = ModelRegistry::new();
    prices.set_price("mock", "m", Price::new(10.0, 30.0).unwrap());
    let limits = Limits { max_cost_micros: Some(20_000), ..Limits::default() };
    let engine = engine(&s, graph(json!({"tools": ["box/paid"]})), limits, Some(prices));
    let events = run(&engine, query("go")).await;
    assert_eq!(*s.tools.remaining.lock().unwrap(), [Some(16_000)]);
    let agent_cost = events.iter().find_map(|event| match event {
        Event::NodeSucceeded { node_id, usage, .. } if node_id.as_ref() == "agent" => usage.map(|u| u.cost_micros),
        _ => None,
    });
    assert_eq!(agent_cost, Some(10_500));
    match events.last() {
        Some(Event::RunSucceeded { usage, .. }) => assert_eq!(usage.cost_micros, 10_500),
        other => panic!("expected success, got {other:?}"),
    }
}

#[cfg(feature = "image-prices")]
#[tokio::test(flavor = "multi_thread")]
async fn a_tool_the_budget_does_not_afford_stops_the_run_with_limit_exceeded() {
    let s = setup(vec![tool_turn("c1", "refused"), text_turn("never asked")]);
    let mut prices = ModelRegistry::new();
    prices.set_price("mock", "m", Price::new(10.0, 30.0).unwrap());
    let limits = Limits { max_cost_micros: Some(20_000), ..Limits::default() };
    let engine = engine(&s, graph(json!({"tools": ["box/refused"]})), limits, Some(prices));
    let events = run(&engine, query("go")).await;
    match events.last() {
        Some(Event::RunFailed { error_type, error, .. }) => {
            assert_eq!(error_type, "limit_exceeded");
            assert!(error.contains("does not afford"), "{error}");
        }
        other => panic!("expected a run stopped by its budget, got {other:?}"),
    }
    assert_eq!(s.model.requests().len(), 1, "the model is not asked again after the refusal");
}

fn engine_for_cost(s: &Setup, limits: Limits, prices: ModelRegistry) -> Engine {
    engine(s, graph(json!({})), limits, Some(prices))
}

fn llm_graph() -> Arc<Graph> {
    let doc = json!({"graph": {
        "nodes": [
            {"id": "start", "type": "start"},
            {"id": "write", "type": "llm", "model": {"provider": "mock", "name": "m"},
             "prompt_template": [{"role": "user", "text": "{{#sys.query#}}"}]},
            {"id": "end", "type": "end", "outputs": [{"variable": "text", "value_selector": ["write", "text"]}]}
        ],
        "edges": [{"source": "start", "target": "write"}, {"source": "write", "target": "end"}]
    }});
    let mut registry = Registry::with_builtins();
    graphrt_llm::register(&mut registry);
    Arc::new(Graph::build(Workflow::from_value(doc).unwrap(), &registry).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_llm_node_is_charged_its_cost_and_a_failed_call_is_paid_for() {
    let mut prices = ModelRegistry::new();
    prices.set_price("mock", "m", Price::new(10.0, 30.0).unwrap());
    // One call: 4 000 micro units, over a 1 000 limit (the model wrote past the output it was allowed).
    let s = setup(vec![text_turn("a poem")]);
    let limits = Limits { max_cost_micros: Some(1_000), ..Limits::default() };
    let events = run(&engine(&s, llm_graph(), limits, Some(prices.clone())), query("write")).await;
    assert!(
        matches!(events.last(), Some(Event::RunFailed { error_type, error, .. }) if error_type == "limit_exceeded" && error.contains("cost budget")),
        "{:?}",
        events.last()
    );
    // The call is paid for all the same, and the run says what it cost.
    assert!(matches!(events.last(), Some(Event::RunFailed { usage, .. }) if usage.cost_micros == 4_000));
    // Without a cost limit the cost is reported too, by the node and by the run.
    let s = setup(vec![text_turn("a poem")]);
    let events = run(&engine(&s, llm_graph(), Limits::default(), Some(prices.clone())), query("write")).await;
    let node_cost = events.iter().find_map(|event| match event {
        Event::NodeSucceeded { usage: Some(usage), .. } if usage.total_tokens > 0 => Some(usage.cost_micros),
        _ => None,
    });
    assert_eq!(node_cost, Some(4_000));
    assert!(matches!(events.last(), Some(Event::RunSucceeded { usage, .. }) if usage.cost_micros == 4_000));
    // A model without a price under a cost budget is refused before it is called:
    // its cost could not be counted.
    let s = setup(vec![MockModel::text("a poem")]);
    let limits = Limits { max_cost_micros: Some(1_000), ..Limits::default() };
    let events = run(&engine(&s, llm_graph(), limits, None), query("write")).await;
    assert!(
        matches!(events.last(), Some(Event::RunFailed { error_type, .. }) if error_type == "price_missing"),
        "{:?}",
        events.last()
    );
    assert!(s.model.requests().is_empty(), "nothing was paid for");
    // Without a cost budget a model needs no price.
    let s = setup(vec![MockModel::text("a poem")]);
    let events = run(&engine(&s, llm_graph(), Limits::default(), None), query("write")).await;
    assert_eq!(outputs(&events)["text"], "a poem");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_idempotency_key_differs_between_turns_even_for_the_same_call_id() {
    // Providers that number calls per turn send `call_0` every turn.
    let s = setup(vec![
        MockModel::tool_calls(&[("call_0", "send", "{}")]),
        MockModel::tool_calls(&[("call_0", "send", "{}")]),
        MockModel::text("sent twice"),
    ]);
    let events = run(&engine(&s, graph(json!({})), Limits::default(), None), query("go")).await;
    assert_eq!(outputs(&events)["text"], "sent twice");
    let keys: Vec<String> = s.tools.calls.lock().unwrap().iter().map(|(_, key)| key.clone().unwrap()).collect();
    assert_eq!(keys.len(), 2);
    assert_ne!(keys[0], keys[1], "{keys:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_call_that_needs_approval_waits_for_it_again_and_is_not_run_twice() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "slow", "{}")]), MockModel::text("done")]);
    let g = graph(
        json!({"require_approval": ["box/slow"], "timeout_ms": 200, "retry": {"max_retries": 1, "interval_ms": 0}}),
    );
    let engine = engine(&s, g, Limits::default(), None);
    let events = run(&engine, query("go")).await;
    let snapshot = match events.last() {
        Some(Event::RunPaused { snapshot, .. }) => Snapshot::from_json(&snapshot.to_json().unwrap()).unwrap(),
        other => panic!("expected a pause, got {other:?}"),
    };
    let mut approve = IndexMap::new();
    approve.insert("agent".to_owned(), Value::from_json(json!({"approved": true})));
    // Approved, it hangs, the timeout cuts it, and the retry asks for approval again.
    let events = run(&engine, RunInput::new().resume(snapshot, approve)).await;
    assert!(matches!(events.last(), Some(Event::RunPaused { .. })), "{:?}", events.last());
    assert_eq!(s.tools.names(), ["slow"], "it ran once");
    assert_eq!(s.model.requests().len(), 1, "the model was not asked again");
    assert!(events.iter().any(|e| matches!(e, Event::NodeProgress { name, .. } if name == "tool_interrupted")));
}

#[tokio::test(flavor = "multi_thread")]
async fn calls_one_after_another_keep_each_result_as_it_comes() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "send", "{}"), ("c2", "slow", "{}")]), MockModel::text("done")]);
    let g =
        graph(json!({"parallel_tool_calls": false, "timeout_ms": 200, "retry": {"max_retries": 1, "interval_ms": 0}}));
    let events = run(&engine(&s, g, Limits::default(), None), query("go")).await;
    assert_eq!(outputs(&events)["text"], "done");
    assert_eq!(s.tools.names(), ["send", "slow"], "send ran once");
    let last = s.model.requests().pop().unwrap();
    assert_eq!(
        tool_results(&last),
        ["send done", "interrupted: this call was started and its outcome is unknown. It was not repeated."]
    );
}

#[test]
fn prices_are_checked() {
    assert!(Price::new(1.0, 2.0).is_ok());
    for (input, output) in [(-1.0, 1.0), (f64::NAN, 1.0), (1.0, f64::INFINITY), (2.0e9, 1.0)] {
        assert!(Price::new(input, output).is_err(), "{input} {output}");
    }
    // A provider that reports only a total is priced as input.
    let price = Price::new(1_000.0, 3_000.0).unwrap();
    let total_only = graphrt_core::event::Usage {
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 2,
        cost_micros: 0,
        ..Default::default()
    };
    assert_eq!(price.cost_micros(&total_only), 2_000);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denial_survives_a_retry_of_the_turn_after_it() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "send", "{}")])]);
    s.model.push_error(rate_limited());
    s.model.push(MockModel::text("not sent"));
    let g = graph(json!({"require_approval": ["box/send"], "retry": {"max_retries": 1, "interval_ms": 0}}));
    let engine = engine(&s, g, Limits::default(), None);
    let events = run(&engine, query("go")).await;
    let snapshot = match events.last() {
        Some(Event::RunPaused { snapshot, .. }) => Snapshot::from_json(&snapshot.to_json().unwrap()).unwrap(),
        other => panic!("expected a pause, got {other:?}"),
    };
    let mut deny = IndexMap::new();
    deny.insert("agent".to_owned(), Value::from_json(json!({"approved": false})));
    let events = run(&engine, RunInput::new().resume(snapshot, deny)).await;
    assert_eq!(outputs(&events)["text"], "not sent", "the retry did not ask for approval again");
    assert!(s.tools.names().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_with_nothing_left_fails_instead_of_answering_past_the_limit() {
    let s = setup(vec![tool_turn("c1", "lookup"), text_turn("never")]);
    // The first turn spends all 200 tokens: no answer is affordable.
    let limits = Limits { max_total_tokens: Some(200), ..Limits::default() };
    let events = run(&engine(&s, graph(json!({})), limits, None), query("go")).await;
    assert!(
        matches!(events.last(), Some(Event::RunFailed { error_type, .. }) if error_type == "limit_exceeded"),
        "{:?}",
        events.last()
    );
    assert_eq!(s.model.requests().len(), 1, "no model call with nothing left");
}

#[tokio::test(flavor = "multi_thread")]
async fn calls_that_never_started_run_after_a_cut_and_are_not_called_interrupted() {
    let s = setup(vec![
        MockModel::tool_calls(&[("c1", "send", "{}"), ("c2", "slow", "{}"), ("c3", "lookup", "{}")]),
        MockModel::text("done"),
    ]);
    let g =
        graph(json!({"parallel_tool_calls": false, "timeout_ms": 200, "retry": {"max_retries": 1, "interval_ms": 0}}));
    let events = run(&engine(&s, g, Limits::default(), None), query("go")).await;
    assert_eq!(outputs(&events)["text"], "done");
    assert_eq!(s.tools.names(), ["send", "slow", "lookup"], "each ran once");
    let last = s.model.requests().pop().unwrap();
    assert_eq!(
        tool_results(&last),
        [
            "send done",
            "interrupted: this call was started and its outcome is unknown. It was not repeated.",
            "lookup done"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_spent_budget_stops_the_run_even_past_an_error_strategy() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "lookup", "{}")]), MockModel::text("never")]);
    let limits = Limits { max_total_tokens: Some(2), ..Limits::default() };
    let g = graph(json!({"error_strategy": "default-value", "default_value": []}));
    let events = run(&engine(&s, g, limits, None), query("go")).await;
    assert!(
        matches!(events.last(), Some(Event::RunFailed { error_type, .. }) if error_type == "limit_exceeded"),
        "the spent budget ends the run, not the node's default value: {:?}",
        events.last()
    );
}

// --- A call never asks for more than the budget leaves ------------------------------------

fn failure(events: &[Event]) -> String {
    match events.last() {
        Some(Event::RunFailed { error, .. }) => error.clone(),
        other => panic!("expected failure, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_asks_for_no_more_output_than_the_token_budget_leaves() {
    let s = setup(vec![MockModel::text("done")]);
    let events = run(
        &engine(&s, graph(json!({"tools": []})), Limits { max_total_tokens: Some(300), ..Limits::default() }, None),
        query("Tell me about Jakarta."),
    )
    .await;
    assert_eq!(outputs(&events)["text"], "done");
    let asked = s.model.requests()[0].output_limit().expect("the output is capped");
    assert!(asked > 0 && asked < 300, "{asked}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_whose_input_alone_passes_the_budget_is_not_made() {
    let s = setup(vec![MockModel::text("done")]);
    let long = "Tell me everything about Jakarta. ".repeat(40);
    let events = run(
        &engine(&s, graph(json!({"tools": []})), Limits { max_total_tokens: Some(50), ..Limits::default() }, None),
        query(&long),
    )
    .await;
    assert!(failure(&events).contains("budget"), "{events:?}");
    assert!(s.model.requests().is_empty(), "refused before the model was paid");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_asks_for_no_more_output_than_the_cost_budget_leaves_and_a_smaller_ask_stays() {
    let mut prices = ModelRegistry::new();
    // 1 per million tokens in, 10 out: 1 micro unit per input token, 10 per output token.
    prices.set_price("mock", "m", Price::new(1.0, 10.0).unwrap());
    let s = setup(vec![MockModel::text("done")]);
    let limits = Limits { max_cost_micros: Some(2_000), ..Limits::default() };
    let events = run(&engine(&s, graph(json!({"tools": []})), limits.clone(), Some(prices.clone())), query("Hi")).await;
    assert_eq!(outputs(&events)["text"], "done");
    let asked = s.model.requests()[0].output_limit().expect("the output is capped");
    assert!(asked > 0 && asked < 200, "at most 2000 micro units of output at 10 each: {asked}");
    // A node that asks for less keeps its own limit.
    let s = setup(vec![MockModel::text("done")]);
    let small = graph(
        json!({"tools": [], "model": {"provider": "mock", "name": "m", "completion_params": {"max_tokens": 12}}}),
    );
    run(&engine(&s, small, limits, Some(prices)), query("Hi")).await;
    assert_eq!(s.model.requests()[0].output_limit(), Some(12));
    assert_eq!(s.model.requests()[0].max_tokens, Some(12), "the node's own limit is never raised");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_whose_budget_affords_an_answer_but_no_tool_call_answers_without_tools() {
    // About 50 to 100 output tokens left after the input: an answer fits, a tool call (128) does not.
    let s = setup(vec![text_turn("from what I have")]);
    let limits = Limits { max_total_tokens: Some(150), ..Limits::default() };
    let events = run(&engine(&s, graph(json!({})), limits, None), query("go")).await;
    assert_eq!(outputs(&events)["text"], "from what I have", "{events:?}");
    let requests = s.model.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].tool_choice, Some(graphrt_llm::ToolChoice::None), "the turn calls no tool");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_cut_at_the_budget_ends_the_agent_with_budget() {
    let mut cut = MockModel::text("a long answer, cut");
    for delta in &mut cut {
        if let graphrt_llm::ChatDelta::Finish(reason) = delta {
            *reason = graphrt_llm::FinishReason::Length;
        }
    }
    let s = setup(vec![with_usage(cut, 20, 80)]);
    let events = run(
        &engine(&s, graph(json!({"tools": []})), Limits { max_total_tokens: Some(200), ..Limits::default() }, None),
        query("go"),
    )
    .await;
    assert_eq!(outputs(&events)["stopped"], "budget", "cut at the budget, not at the node's own limit");
}
