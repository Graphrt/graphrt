//! Approval: pausing for a person and resuming with their decisions.

use super::*;

#[tokio::test]
async fn approval_pauses_and_resumes() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "add", r#"{"a":2,"b":2}"#)]), MockModel::text("4")]);
    let node = agent(json!({"tools": [{"provider": "math", "name": "add"}], "require_approval": ["math/add"]}));
    let paused = match node.run(ctx(&s)).await.unwrap() {
        NodeOutcome::Paused(p) => p,
        NodeOutcome::Completed(_) => panic!("expected pause"),
    };
    assert_eq!(paused.kind, "tool_approval");
    assert_eq!(paused.data.get_path(&["calls", "0", "name"]), Some(Value::from("add")));
    assert!(s.tools.calls.lock().unwrap().is_empty(), "nothing runs before approval");

    // The saved state survives serialization (snapshots store it as JSON).
    let state: Json = serde_json::from_str(&paused.state.to_string()).unwrap();
    let resumed = ctx(&s).with_resume(Some(Resume { state, input: Some(Value::from_json(json!({"approved": true}))) }));
    let out = completed(node.run(resumed).await);
    assert_eq!(out.outputs["text"], Value::from("4"));
    assert_eq!(s.tools.calls.lock().unwrap().as_slice(), ["add"]);
}

/// A tool that sends or pays waits for a person without being listed in
/// `require_approval`; one that only reads runs. The pause says what each
/// waiting call would do.
#[tokio::test]
async fn send_and_pay_tools_wait_for_approval_by_default() {
    let calls = [("c1", "lookup", "{}"), ("c2", "notify", "{}"), ("c3", "refund", "{}")];
    let s = setup(vec![MockModel::tool_calls(&calls), MockModel::text("done")]);
    let node = agent(json!({"tools": ["shop/*"]}));
    let NodeOutcome::Paused(paused) = node.run(ctx(&s)).await.unwrap() else { panic!("expected pause") };
    assert_eq!(paused.kind, "tool_approval");
    let waiting = paused.data.to_json();
    let names: Vec<&str> = waiting["calls"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["notify", "refund"]);
    assert_eq!(waiting["calls"][0]["effects"], json!(["send"]));
    assert_eq!(waiting["calls"][1]["effects"], json!(["pay"]));
    assert_eq!(s.shop.calls.lock().unwrap().as_slice(), ["lookup"], "only the read ran");

    let state: Json = serde_json::from_str(&paused.state.to_string()).unwrap();
    let input = Value::from_json(json!({"approved": true}));
    let out = completed(node.run(ctx(&s).with_resume(Some(Resume { state, input: Some(input) }))).await);
    assert_eq!(out.outputs["text"], Value::from("done"));
    assert_eq!(s.shop.calls.lock().unwrap().as_slice(), ["lookup", "notify", "refund"]);
}

/// A tool that writes runs by default; `ask_before_effects: [write]` makes it wait, and
/// `auto_approve` still lets a named one through.
#[tokio::test]
async fn ask_before_effects_makes_writing_tools_wait() {
    let calls = [("c1", "lookup", "{}"), ("c2", "update", "{}")];
    let s = setup(vec![MockModel::tool_calls(&calls), MockModel::text("done")]);
    let out = completed(agent(json!({"tools": ["shop/*"]})).run(ctx(&s)).await);
    assert_eq!(out.outputs["text"], Value::from("done"));
    assert_eq!(s.shop.calls.lock().unwrap().as_slice(), ["lookup", "update"], "writes run by default");

    let s = setup(vec![MockModel::tool_calls(&calls), MockModel::text("done")]);
    let node = agent(json!({"tools": ["shop/*"], "ask_before_effects": ["write"]}));
    let NodeOutcome::Paused(paused) = node.run(ctx(&s)).await.unwrap() else { panic!("expected pause") };
    let waiting = paused.data.to_json();
    assert_eq!(waiting["calls"][0]["name"], "update");
    assert_eq!(waiting["calls"][0]["effects"], json!(["write"]));
    assert_eq!(s.shop.calls.lock().unwrap().as_slice(), ["lookup"]);

    let s = setup(vec![MockModel::tool_calls(&calls), MockModel::text("done")]);
    let node = agent(json!({"tools": ["shop/*"], "ask_before_effects": ["write"], "auto_approve": ["shop/update"]}));
    completed(node.run(ctx(&s)).await);
    assert_eq!(s.shop.calls.lock().unwrap().as_slice(), ["lookup", "update"]);

    // Send and pay keep waiting whatever the list says.
    let s = setup(vec![MockModel::tool_calls(&[("c1", "notify", "{}")]), MockModel::text("done")]);
    let node = agent(json!({"tools": ["shop/*"], "ask_before_effects": ["write"]}));
    assert!(matches!(node.run(ctx(&s)).await.unwrap(), NodeOutcome::Paused(_)));
    let bad =
        NodeDoc::new("a", "agent", json!({"model": {"provider": "p", "name": "m"}, "ask_before_effects": ["delete"]}));
    assert!(AgentNode::from_doc(&bad).is_err(), "an unknown effect is a configuration error");
}

/// `auto_approve` lets a send or pay tool run without a person;
/// `require_approval` wins when a tool is in both.
#[tokio::test]
async fn auto_approve_lets_named_effect_tools_run() {
    let calls = [("c1", "notify", "{}"), ("c2", "refund", "{}")];
    let s = setup(vec![MockModel::tool_calls(&calls), MockModel::text("done")]);
    let node = agent(json!({"tools": ["shop/*"], "auto_approve": ["shop/notify", "refund"]}));
    let out = completed(node.run(ctx(&s)).await);
    assert_eq!(out.outputs["text"], Value::from("done"));
    assert_eq!(s.shop.calls.lock().unwrap().as_slice(), ["notify", "refund"]);

    let s = setup(vec![MockModel::tool_calls(&calls), MockModel::text("done")]);
    let node = agent(json!({"tools": ["shop/*"], "auto_approve": ["*"], "require_approval": ["shop/refund"]}));
    let NodeOutcome::Paused(paused) = node.run(ctx(&s)).await.unwrap() else { panic!("expected pause") };
    assert_eq!(paused.data.to_json()["calls"][0]["name"], "refund");
    assert_eq!(s.shop.calls.lock().unwrap().as_slice(), ["notify"]);
}

#[tokio::test]
async fn denied_calls_are_reported_to_the_model() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "add", "{}")]), MockModel::text("fine")]);
    let node = agent(json!({"require_approval": ["*"]}));
    let NodeOutcome::Paused(p) = node.run(ctx(&s)).await.unwrap() else { panic!("expected pause") };
    let input = Value::from_json(json!({"approvals": {"c1": false}, "reason": "not now"}));
    let out = completed(node.run(ctx(&s).with_resume(Some(Resume { state: p.state, input: Some(input) }))).await);
    assert_eq!(out.outputs["text"], Value::from("fine"));
    assert!(s.tools.calls.lock().unwrap().is_empty());
    let last_request = s.model.requests().pop().unwrap();
    assert!(last_request.messages.iter().any(|m| m.text().contains("not now")));
}

#[tokio::test]
async fn only_gated_calls_wait_for_approval() {
    let s = setup(vec![
        MockModel::tool_calls(&[("c1", "add", r#"{"a":1,"b":1}"#), ("c2", "fail", "{}")]),
        MockModel::text("done"),
    ]);
    let node = agent(json!({"require_approval": ["math/fail"]}));
    let NodeOutcome::Paused(p) = node.run(ctx(&s)).await.unwrap() else { panic!("expected pause") };
    assert_eq!(s.tools.calls.lock().unwrap().as_slice(), ["add"], "ungated calls run immediately");
    assert_eq!(p.data.get_path(&["calls", "0", "id"]), Some(Value::from("c2")));
    assert!(p.data.get_path(&["calls", "1"]).is_none());

    // No decision (or one that is not understood) keeps the run paused.
    for input in [None, Some(Value::from("yes")), Some(Value::from_json(json!({"approved": "true"})))] {
        let resumed = ctx(&s).with_resume(Some(Resume { state: p.state.clone(), input }));
        assert!(matches!(node.run(resumed).await.unwrap(), NodeOutcome::Paused(_)));
    }
    assert_eq!(s.tools.calls.lock().unwrap().len(), 1);

    let input = Value::from_json(json!({"approvals": {"c2": true}}));
    let out = completed(node.run(ctx(&s).with_resume(Some(Resume { state: p.state, input: Some(input) }))).await);
    assert_eq!(out.outputs["text"], Value::from("done"));
    assert_eq!(s.tools.calls.lock().unwrap().as_slice(), ["add", "fail"]);
}

#[tokio::test]
async fn per_call_decisions_can_arrive_in_steps() {
    let s = setup(vec![
        MockModel::tool_calls(&[("c1", "add", r#"{"a":1,"b":1}"#), ("c2", "add", r#"{"a":2,"b":2}"#)]),
        MockModel::text("ok"),
    ]);
    let node = agent(json!({"require_approval": ["*"], "parallel_tool_calls": false}));
    let NodeOutcome::Paused(p) = node.run(ctx(&s)).await.unwrap() else { panic!("expected pause") };
    let input = Value::from_json(json!({"approvals": {"c1": true}}));
    let NodeOutcome::Paused(p2) =
        node.run(ctx(&s).with_resume(Some(Resume { state: p.state, input: Some(input) }))).await.unwrap()
    else {
        panic!("c2 is still undecided")
    };
    assert_eq!(s.tools.calls.lock().unwrap().len(), 1);
    assert_eq!(p2.data.get_path(&["calls", "0", "id"]), Some(Value::from("c2")));
    let input = Value::from_json(json!({"approved": false}));
    let out = completed(node.run(ctx(&s).with_resume(Some(Resume { state: p2.state, input: Some(input) }))).await);
    assert_eq!(out.outputs["text"], Value::from("ok"));
    assert_eq!(s.tools.calls.lock().unwrap().len(), 1, "c2 was denied");
}
