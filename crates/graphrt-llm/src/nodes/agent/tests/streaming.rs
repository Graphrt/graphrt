//! Streaming: the answer token by token, and the preambles of tool turns.

use super::*;

fn text_chunks(s: &Setup) -> Vec<String> {
    s.events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            Event::NodeChunk { field, chunk, .. } if field.as_ref() == "text" => Some(chunk.clone()),
            _ => None,
        })
        .collect()
}

fn thought(s: &Setup) -> Option<Value> {
    s.events.lock().unwrap().iter().find_map(|e| match e {
        Event::NodeProgress { name, data, .. } if name == "agent_thought" => Some(data.clone()),
        _ => None,
    })
}

fn tokens(pieces: &[&str]) -> Vec<crate::ChatDelta> {
    let mut out: Vec<crate::ChatDelta> = pieces.iter().map(|p| crate::ChatDelta::Text((*p).into())).collect();
    out.push(crate::ChatDelta::Finish(FinishReason::Stop));
    out
}

#[tokio::test]
async fn final_answer_streams_token_by_token() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "add", r#"{"a":2,"b":3}"#)]), tokens(&["It", " is", " 5", "."])]);
    let out = completed(agent(json!({})).run(ctx(&s)).await);
    // One chunk per provider delta, on a turn that was still allowed to call tools.
    assert_eq!(text_chunks(&s), ["It", " is", " 5", "."]);
    assert_eq!(out.outputs["text"], Value::from("It is 5."));
    assert_eq!(s.model.requests()[1].tool_choice, Some(ToolChoice::Auto));
}

#[tokio::test]
async fn preamble_before_a_tool_call_is_streamed_and_kept_in_the_answer() {
    let mut first = tokens(&["Let me", " check."]);
    first.pop();
    first.extend(MockModel::tool_calls(&[("c1", "add", r#"{"a":2,"b":3}"#)]));
    let s = setup(vec![first, tokens(&["It is", " 5."])]);
    let out = completed(agent(json!({})).run(ctx(&s)).await);
    let chunks = text_chunks(&s);
    assert_eq!(chunks, ["Let me", " check.", "\n\n", "It is", " 5."]);
    assert_eq!(out.outputs["text"], Value::from(chunks.concat().as_str()));
    let thought = thought(&s).unwrap();
    assert_eq!(thought.get_path(&["text"]), Some(Value::from("Let me check.")));
    assert_eq!(thought.get_path(&["streamed"]), Some(Value::Bool(true)));
    // The history keeps each turn separate: the preamble belongs to the tool-call turn.
    let second = &s.model.requests()[1].messages;
    assert_eq!(second[2].text(), "Let me check.");
    assert_eq!(second[2].tool_calls.len(), 1);
}

#[tokio::test]
async fn tool_call_fragments_and_later_text_are_never_streamed() {
    use crate::ChatDelta::{Finish, Text, ToolCall};
    let first = vec![
        Text("A".into()),
        ToolCall { index: 0, id: Some("c1".into()), name: Some("add".into()), arguments: r#"{"a":"#.into() },
        Text("B".into()),
        ToolCall { index: 0, id: None, name: None, arguments: "1}".into() },
        Finish(FinishReason::ToolCalls),
    ];
    let s = setup(vec![first, MockModel::text("done")]);
    let out = completed(agent(json!({})).run(ctx(&s)).await);
    assert_eq!(text_chunks(&s), ["A", "\n\n", "done"]);
    assert_eq!(out.outputs["text"], Value::from("A\n\ndone"));
    assert_eq!(thought(&s).unwrap().get_path(&["text"]), Some(Value::from("AB")));
    assert_eq!(s.tools.calls.lock().unwrap().as_slice(), ["add"]);
}

#[tokio::test]
async fn stream_tool_turns_false_buffers_tool_turns() {
    let mut first = vec![crate::ChatDelta::Text("Let me check.".into())];
    first.extend(MockModel::tool_calls(&[("c1", "add", r#"{"a":2,"b":3}"#)]));
    let s = setup(vec![first, tokens(&["It is", " 5."])]);
    let out = completed(agent(json!({"stream_tool_turns": false})).run(ctx(&s)).await);
    assert_eq!(out.outputs["stopped_reason"], Value::from("completed"));
    assert_eq!(text_chunks(&s), ["It is 5."]);
    assert_eq!(out.outputs["text"], Value::from("It is 5."));
    let thought = thought(&s).unwrap();
    assert_eq!(thought.get_path(&["text"]), Some(Value::from("Let me check.")));
    assert_eq!(thought.get_path(&["streamed"]), Some(Value::Bool(false)));
}

#[tokio::test]
async fn forced_final_turn_streams_token_by_token() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "add", r#"{"a":1,"b":1}"#)]), tokens(&["=", "2"])]);
    let out = completed(agent(json!({"max_iterations": 2, "stream_tool_turns": false})).run(ctx(&s)).await);
    assert_eq!(text_chunks(&s), ["=", "2"]);
    assert_eq!(out.outputs["text"], Value::from("=2"));
}

#[tokio::test]
async fn preamble_survives_a_tool_approval_pause() {
    let mut first = vec![crate::ChatDelta::Text("Checking.".into())];
    first.extend(MockModel::tool_calls(&[("c1", "add", r#"{"a":2,"b":2}"#)]));
    let s = setup(vec![first, MockModel::text("4")]);
    let node = agent(json!({"require_approval": ["add"]}));
    let NodeOutcome::Paused(paused) = node.run(ctx(&s)).await.unwrap() else { panic!("expected pause") };
    let state: Json = serde_json::from_str(&paused.state.to_string()).unwrap();
    let resumed = ctx(&s).with_resume(Some(Resume { state, input: Some(Value::from_json(json!({"approved": true}))) }));
    let out = completed(node.run(resumed).await);
    assert_eq!(out.outputs["text"], Value::from("Checking.\n\n4"));
    assert_eq!(text_chunks(&s), ["Checking.", "\n\n", "4"]);
}
