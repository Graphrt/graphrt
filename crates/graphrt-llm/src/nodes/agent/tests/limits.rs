//! The step's own limits: `max_tool_calls` over all turns and `budget`.

use super::*;

fn add(id: &str) -> (&str, &str, &str) {
    (id, "add", r#"{"a":1,"b":1}"#)
}

#[tokio::test]
async fn the_step_s_tool_calls_are_limited_over_all_its_turns() {
    let s = setup(vec![
        MockModel::tool_calls(&[add("c1"), add("c2")]),
        MockModel::tool_calls(&[add("c3"), add("c4")]),
        MockModel::text("done"),
    ]);
    let out = completed(agent(json!({"max_tool_calls": 3, "parallel_tool_calls": false})).run(ctx(&s)).await);
    // Three calls ran; the fourth got an error result for the model.
    assert_eq!(s.tools.calls.lock().unwrap().len(), 3);
    let log = out.outputs["tool_calls"].as_array().unwrap().to_vec();
    assert_eq!(log.len(), 4);
    let rejected: Vec<&Value> =
        log.iter().filter(|entry| entry.get_path(&["is_error"]) == Some(Value::Bool(true))).collect();
    assert_eq!(rejected.len(), 1);
    assert!(
        rejected[0]
            .get_path(&["result"])
            .and_then(|r| r.as_str().map(str::to_owned))
            .is_some_and(|r| r.contains("limit of tool calls"))
    );
    // The limit reached, the last turn answered without tools.
    assert_eq!(out.outputs["stopped_reason"], Value::from("max_tool_calls"));
    let requests = s.model.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].tool_choice, Some(ToolChoice::None));
}

#[tokio::test]
async fn a_step_under_its_tool_call_limit_ends_as_before() {
    let s = setup(vec![MockModel::tool_calls(&[add("c1")]), MockModel::text("2")]);
    let out = completed(agent(json!({"max_tool_calls": 5})).run(ctx(&s)).await);
    assert_eq!(out.outputs["stopped_reason"], Value::from("completed"));
}

#[tokio::test]
async fn the_step_s_token_budget_ends_it_with_an_answer() {
    // Each scripted turn spends 2 tokens: after the first, 3 are left, not enough for two more turns.
    let s = setup(vec![MockModel::tool_calls(&[add("c1")]), MockModel::text("2")]);
    let out = completed(agent(json!({"budget": {"max_total_tokens": 5}})).run(ctx(&s)).await);
    assert_eq!(out.outputs["text"], Value::from("2"));
    assert_eq!(out.outputs["stopped_reason"], Value::from("budget"));
    assert_eq!(s.model.requests()[1].tool_choice, Some(ToolChoice::None));
    // A budget with room leaves the loop alone.
    let s = setup(vec![MockModel::tool_calls(&[add("c1")]), MockModel::text("2")]);
    let out = completed(agent(json!({"budget": {"max_total_tokens": 1000}})).run(ctx(&s)).await);
    assert_eq!(out.outputs["stopped_reason"], Value::from("completed"));
    assert_eq!(s.model.requests()[1].tool_choice, Some(ToolChoice::Auto));
}

fn priced_ctx(s: &Setup) -> NodeContext {
    let mut models = ModelRegistry::new().with("openai", Arc::clone(&s.model) as Arc<dyn crate::ChatModel>);
    // One micro unit per token: each scripted turn costs 2.
    let price = serde_json::from_value(json!({"input_per_million": 1.0, "output_per_million": 1.0})).unwrap();
    models.set_price("openai", "gpt", price);
    let mut tool_registry = ToolRegistry::new();
    tool_registry.add("math", Arc::clone(&s.tools) as Arc<dyn ToolRuntime>);
    let services = Services::new().with(models).with(tool_registry);
    let mut pool = VariablePool::new();
    pool.insert("sys", "query", Value::from("what is 2+3?"));
    NodeContext::for_test("agent", pool).with_services(Arc::new(services))
}

#[tokio::test]
async fn the_step_s_cost_budget_counts_its_turns_at_the_model_s_price() {
    let turns = || {
        vec![
            MockModel::tool_calls(&[add("c1")]),
            MockModel::tool_calls(&[add("c2")]),
            MockModel::tool_calls(&[add("c3")]),
            MockModel::text("done"),
        ]
    };
    // 2 spent per turn: after two turns 3 of 7 are left, less than two more turns.
    let s = setup(turns());
    let out = completed(agent(json!({"budget": {"max_cost_micros": 7}})).run(priced_ctx(&s)).await);
    assert_eq!(out.outputs["stopped_reason"], Value::from("budget"));
    assert_eq!(s.tools.calls.lock().unwrap().len(), 2);
    // Without a price the cost is unknown: the step answers after its first turn.
    let s = setup(turns());
    let out = completed(agent(json!({"budget": {"max_cost_micros": 1_000_000}})).run(ctx(&s)).await);
    assert_eq!(out.outputs["stopped_reason"], Value::from("budget"));
    assert_eq!(s.tools.calls.lock().unwrap().len(), 1);
}

#[test]
fn the_limits_are_checked_when_the_document_is_read() {
    let doc = |extra: Json| {
        let mut config = json!({"model": {"provider": "p", "name": "m"}});
        if let (Some(c), Json::Object(e)) = (config.as_object_mut(), extra) {
            c.extend(e);
        }
        AgentNode::from_doc(&NodeDoc::new("a", "agent", config))
    };
    for bad in [
        json!({"max_tool_calls": 0}),
        json!({"budget": {}}),
        json!({"budget": {"max_total_tokens": 0}}),
        json!({"budget": {"max_cost_micros": 0, "max_total_tokens": 10}}),
        json!({"budget": {"max_tokens": 10}}),
    ] {
        assert!(doc(bad.clone()).is_err(), "{bad}");
    }
    assert!(doc(json!({"max_tool_calls": 1, "budget": {"max_cost_micros": 1}})).is_ok());
}
