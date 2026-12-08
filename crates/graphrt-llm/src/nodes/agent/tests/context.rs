//! The context guard: trimming a conversation that outgrows the model's window.

use graphrt_core::event::Usage;

use super::*;

/// Tool `page {}`: a long result, like a fetched web page.
#[cfg(feature = "context")]
#[derive(Debug, Default)]
struct PageTools {
    calls: Mutex<usize>,
}

#[cfg(feature = "context")]
impl ToolRuntime for PageTools {
    fn list(&self) -> BoxFuture<'_, Result<Vec<ToolSpec>, ToolError>> {
        let spec = ToolSpec {
            name: "page".into(),
            description: "fetch a page".into(),
            parameters: json!({}),
            effects: Vec::new(),
        };
        Box::pin(async move { Ok(vec![spec]) })
    }

    fn call<'a>(
        &'a self,
        _name: &'a str,
        _arguments: Json,
        _context: &'a ToolCallContext,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        let n = {
            let mut calls = self.calls.lock().unwrap();
            *calls += 1;
            *calls
        };
        Box::pin(async move { Ok(ToolOutput::text(format!("page {n}: {}", "lorem ".repeat(3_500)))) })
    }
}

/// A context with the `page` and `math` tools and a model that fetches
/// `pages` pages, one per turn, before the rest of its script.
#[cfg(feature = "context")]
fn page_ctx(pages: usize) -> (Setup, Arc<PageTools>, impl Fn() -> NodeContext) {
    let s = setup((1..=pages).map(|n| MockModel::tool_calls(&[(&format!("p{n}"), "page", "{}")])).collect());
    let page_tools = Arc::new(PageTools::default());
    let (model, tools, events) = (Arc::clone(&s.model), Arc::clone(&s.tools), Arc::clone(&s.events));
    let pages = Arc::clone(&page_tools);
    let ctx = move || {
        let mut tool_registry = ToolRegistry::new();
        tool_registry.add("math", Arc::clone(&tools) as Arc<dyn ToolRuntime>);
        tool_registry.add("web", Arc::clone(&pages) as Arc<dyn ToolRuntime>);
        let services = Services::new()
            .with(ModelRegistry::new().with("openai", Arc::clone(&model) as Arc<dyn crate::ChatModel>))
            .with(tool_registry);
        let mut pool = VariablePool::new();
        pool.insert("sys", "query", Value::from("read the pages"));
        let events = Arc::clone(&events);
        NodeContext::for_test("agent", pool)
            .with_services(Arc::new(services))
            .with_sink(Arc::new(move |e| events.lock().unwrap().push(e)))
    };
    (s, page_tools, ctx)
}

#[cfg(feature = "context")]
fn page_agent(extra: Json) -> AgentNode {
    let mut config = json!({"tools": ["web/*", "math/*"], "max_iterations": 30});
    if let (Some(c), Json::Object(e)) = (config.as_object_mut(), extra) {
        c.extend(e);
    }
    agent(config)
}

/// Every tool result of a request has its call in the assistant message
/// before its run of results, and every call has its result.
#[cfg(feature = "context")]
fn assert_request_pairs(messages: &[Message]) {
    let mut open: Vec<String> = Vec::new();
    for message in messages {
        if message.role == Role::Tool {
            let id = message.tool_call_id.clone().unwrap();
            assert!(open.contains(&id), "result {id} without its call");
            open.retain(|other| other != &id);
        } else {
            assert!(open.is_empty(), "calls without results: {open:?}");
            open = message.tool_calls.iter().map(|call| call.id.clone()).collect();
        }
    }
    assert!(open.is_empty(), "calls without results: {open:?}");
}

#[cfg(feature = "context")]
fn progress_named(events: &Mutex<Vec<Event>>, wanted: &str) -> Vec<Json> {
    events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            Event::NodeProgress { name, data, .. } if name == wanted => Some(data.to_json()),
            _ => None,
        })
        .collect()
}

#[cfg(feature = "context")]
fn too_long(window: u64, sent: u64) -> crate::LlmError {
    crate::LlmError::ContextLength(format!(
        "This model's maximum context length is {window} tokens. However, your messages resulted in {sent} tokens."
    ))
}

#[cfg(feature = "context")]
#[tokio::test]
async fn a_turn_refused_for_its_size_is_trimmed_and_sent_again() {
    let (s, pages, ctx) = page_ctx(6);
    s.model.push_error(too_long(20_000, 36_500));
    s.model.push(MockModel::text("done"));
    let out = completed(page_agent(json!({})).run(ctx()).await);
    assert_eq!(out.outputs["text"], Value::from("done"));
    assert_eq!(out.outputs["stopped_reason"], Value::from("completed"));
    // The outputs say that the model was not sent everything.
    assert_eq!(
        out.outputs["context"].to_json(),
        json!({"removed_messages": 8, "placeholders": 0, "cut_results": 1, "summarized": false, "unsummarized_messages": 0})
    );
    assert_eq!(*pages.calls.lock().unwrap(), 6, "no tool ran twice");
    // Six tool turns, the refused turn and the same turn again.
    let requests = s.model.requests();
    assert_eq!(requests.len(), 8);
    let (refused, retried) = (&requests[6], &requests[7]);
    assert!(crate::context::estimate_messages(&retried.messages) < 15_000);
    assert!(
        crate::context::estimate_messages(&refused.messages) > 30_000,
        "nothing was trimmed before the provider refused"
    );
    assert_request_pairs(&retried.messages);
    assert_eq!(retried.messages[0], refused.messages[0], "the system message is unchanged");
    let user = retried.messages.iter().find(|m| m.role == Role::User).unwrap().text();
    assert!(user.ends_with("read the pages"), "the request stays");
    assert!(user.starts_with("[Context note, written by the runtime. 8 earlier message(s)"), "{user}");
    assert_eq!(retried.tools, refused.tools);
    let trims = progress_named(&s.events, "context_trimmed");
    assert_eq!(trims.len(), 1);
    assert_eq!(trims[0]["reason"], "provider_limit");
    // The `tool_calls` output still has every result in full.
    let log = out.outputs["tool_calls"].as_array().unwrap().to_vec();
    assert_eq!(log.len(), 6);
    assert!(log[0].get_path(&["result"]).unwrap().to_text().len() > 20_000);
}

#[cfg(feature = "context")]
#[tokio::test]
async fn a_second_refusal_fails_the_node_with_the_same_kind() {
    let (s, pages, ctx) = page_ctx(6);
    s.model.push_error(too_long(20_000, 36_500));
    s.model.push_error(too_long(20_000, 21_000));
    s.model.push(MockModel::text("never reached"));
    let error = page_agent(json!({})).run(ctx()).await.unwrap_err();
    assert_eq!(error.kind, "model_context_length");
    assert!(!error.retryable);
    assert!(error.message.contains("21000 tokens"), "the provider's own words: {}", error.message);
    assert!(error.message.contains("already trimmed the conversation and sent it again"), "{}", error.message);
    assert_eq!(s.model.requests().len(), 8, "sent again once, not in a loop");
    assert_eq!(*pages.calls.lock().unwrap(), 6);
}

#[cfg(feature = "context")]
#[tokio::test]
async fn off_fails_on_the_first_refusal_as_before() {
    let (s, _, ctx) = page_ctx(6);
    s.model.push_error(too_long(20_000, 36_500));
    s.model.push(MockModel::text("never reached"));
    let error = page_agent(json!({"context_window": "off"})).run(ctx()).await.unwrap_err();
    assert_eq!(error.kind, "model_context_length");
    assert_eq!(s.model.requests().len(), 7);
    assert!(progress_named(&s.events, "context_trimmed").is_empty());
}

#[cfg(feature = "context")]
#[tokio::test]
async fn a_run_that_fits_is_sent_exactly_as_before() {
    let (s, _, ctx) = page_ctx(3);
    s.model.push(MockModel::text("done"));
    let guarded = completed(page_agent(json!({})).run(ctx()).await);
    let with_guard = s.model.requests();
    let (s, _, ctx) = page_ctx(3);
    s.model.push(MockModel::text("done"));
    let plain = completed(page_agent(json!({"context_window": "off"})).run(ctx()).await);
    assert_eq!(with_guard, s.model.requests());
    assert_eq!(guarded.outputs, plain.outputs);
    assert!(!guarded.outputs.contains_key("context"), "nothing was trimmed, so there is nothing to say");
    assert!(progress_named(&s.events, "context_trimmed").is_empty());
}

#[cfg(feature = "context")]
#[tokio::test]
async fn a_set_limit_keeps_every_request_under_it() {
    let (s, pages, ctx) = page_ctx(12);
    s.model.push(MockModel::text("done"));
    let node = page_agent(json!({"context_window": {"max_tokens": 40_000}}));
    let out = completed(node.run(ctx()).await);
    assert_eq!(out.outputs["text"], Value::from("done"));
    assert_eq!(*pages.calls.lock().unwrap(), 12);
    for (turn, request) in s.model.requests().iter().enumerate() {
        let size =
            crate::context::estimate_messages(&request.messages) + crate::context::estimate_tools(&request.tools);
        assert!(size <= 40_000, "turn {turn}: {size}");
        assert_request_pairs(&request.messages);
    }
    // Old results became placeholders, their calls are still in the conversation.
    let last = s.model.requests().pop().unwrap();
    let placeholders =
        last.messages.iter().filter(|m| m.text().starts_with("[tool result removed to save context")).count();
    assert!(placeholders >= 3, "{placeholders}");
    assert!(last.messages.iter().any(|m| m.text() == "read the pages"), "nothing was removed, so no note");
    let trims = progress_named(&s.events, "context_trimmed");
    assert!(!trims.is_empty() && trims.len() < 6, "trimmed in large steps, not on every turn: {}", trims.len());
    assert!(trims.iter().all(|trim| trim["reason"] == "budget"));
    // The result says so too, not only the events.
    let Value::Object(context) = &out.outputs["context"] else { panic!("no context output: {:?}", out.outputs) };
    assert!(context["placeholders"].to_json().as_u64().unwrap() >= 3);
}

#[cfg(feature = "context")]
#[tokio::test]
async fn a_window_one_run_learned_is_used_by_the_next_run() {
    // One registry for both runs, as a host keeps it.
    let (s, pages, _) = page_ctx(6);
    let registry = ModelRegistry::new().with("openai", Arc::clone(&s.model) as Arc<dyn crate::ChatModel>);
    let (tools, events) = (Arc::clone(&s.tools), Arc::clone(&s.events));
    let ctx = move || {
        let mut tool_registry = ToolRegistry::new();
        tool_registry.add("math", Arc::clone(&tools) as Arc<dyn ToolRuntime>);
        tool_registry.add("web", Arc::clone(&pages) as Arc<dyn ToolRuntime>);
        let mut pool = VariablePool::new();
        pool.insert("sys", "query", Value::from("read the pages"));
        let events = Arc::clone(&events);
        NodeContext::for_test("agent", pool)
            .with_services(Arc::new(Services::new().with(registry.clone()).with(tool_registry)))
            .with_sink(Arc::new(move |e| events.lock().unwrap().push(e)))
    };
    s.model.push_error(too_long(20_000, 36_500));
    s.model.push(MockModel::text("done"));
    completed(page_agent(json!({})).run(ctx()).await);
    let first_run = s.model.requests().len();
    s.events.lock().unwrap().clear();
    // The second run reads as many pages, and no refusal is queued: it
    // trims before sending, from what the first run learned.
    for n in 1..=6 {
        s.model.push(MockModel::tool_calls(&[(&format!("q{n}"), "page", "{}")]));
    }
    s.model.push(MockModel::text("done again"));
    let out = completed(page_agent(json!({})).run(ctx()).await);
    assert_eq!(out.outputs["text"], Value::from("done again"));
    let requests = s.model.requests();
    assert_eq!(requests.len() - first_run, 7, "no request of the second run was refused");
    for request in &requests[first_run..] {
        let size =
            crate::context::estimate_messages(&request.messages) + crate::context::estimate_tools(&request.tools);
        assert!(size < 20_000, "{size}");
    }
    let trims = progress_named(&s.events, "context_trimmed");
    assert!(!trims.is_empty() && trims.iter().all(|trim| trim["reason"] == "budget"), "{trims:?}");
}

#[cfg(feature = "context")]
#[tokio::test]
async fn what_the_guard_learned_survives_a_pause() {
    let (s, _, ctx) = page_ctx(6);
    s.model.push_error(too_long(20_000, 36_500));
    s.model.push(MockModel::tool_calls(&[("c1", "add", r#"{"a":2,"b":2}"#)]));
    s.model.push(MockModel::tool_calls(&[("p7", "page", "{}")]));
    s.model.push(MockModel::text("done"));
    let node = page_agent(json!({"require_approval": ["math/add"]}));
    let NodeOutcome::Paused(paused) = node.run(ctx()).await.unwrap() else { panic!("expected pause") };
    let state: Json = serde_json::from_str(&paused.state.to_string()).unwrap();
    assert_eq!(state["context"]["window"], 20_000);
    let trimmed =
        ["removed", "placeholders", "cut"].iter().map(|k| state["context"][k].as_u64().unwrap_or(0)).sum::<u64>();
    assert!(trimmed > 0, "the refusal trimmed something: {}", state["context"]);
    // The call that waits for approval was not trimmed away.
    let pending_id = paused.data.get_path(&["calls", "0", "id"]).unwrap().to_text();
    assert!(state["messages"].to_string().contains(&format!(r#""id":"{pending_id}""#)));

    let resume = Resume { state, input: Some(Value::from_json(json!({"approved": true}))) };
    let out = completed(node.run(ctx().with_resume(Some(resume))).await);
    assert_eq!(out.outputs["text"], Value::from("done"));
    assert_eq!(s.tools.calls.lock().unwrap().as_slice(), ["add"]);
    // After the resume the loop still knows the window: no request is refused or oversized.
    for request in s.model.requests().iter().skip(7) {
        assert!(crate::context::estimate_messages(&request.messages) <= 15_000);
        assert_request_pairs(&request.messages);
    }
}

#[cfg(feature = "context")]
#[tokio::test]
async fn the_note_is_added_to_each_request_once_and_never_stored() {
    let (s, _, ctx) = page_ctx(6);
    s.model.push_error(too_long(20_000, 36_500));
    s.model.push(MockModel::text("Pages one to four were about lorem."));
    // Two more tool turns after the trim, then a call that pauses the run.
    s.model.push(MockModel::tool_calls(&[("a1", "add", r#"{"a":1,"b":1}"#)]));
    s.model.push(MockModel::tool_calls(&[("a2", "add", r#"{"a":2,"b":2}"#)]));
    s.model.push(MockModel::tool_calls(&[("c1", "fail", "{}")]));
    let node = page_agent(json!({"require_approval": ["math/fail"], "context_window": "summarize"}));
    let NodeOutcome::Paused(paused) = node.run(ctx()).await.unwrap() else { panic!("expected pause") };
    // Every request after the trim carries the note exactly once, in front of the request.
    let requests = s.model.requests();
    assert_eq!(requests.len(), 11);
    for request in requests.iter().skip(8) {
        let text: String = request.messages.iter().map(Message::text).collect();
        assert_eq!(text.matches("[Context note").count(), 1);
        assert_eq!(text.matches("[End of context note]").count(), 1);
        let user = request.messages.iter().find(|m| m.role == Role::User).unwrap().text();
        assert!(user.contains("Pages one to four were about lorem.") && user.ends_with("read the pages"));
    }
    let state: Json = serde_json::from_str(&paused.state.to_string()).unwrap();
    // The summary and the count are in the saved state. The note itself is not in any stored message.
    assert_eq!(state["context"]["summary"], "Pages one to four were about lorem.");
    assert!(state["context"]["removed"].as_u64().unwrap() > 0);
    assert!(!state["messages"].to_string().contains("Context note"));

    let (s3, _, ctx3) = page_ctx(0);
    s3.model.push(MockModel::text("done"));
    let resume = Resume { state, input: Some(Value::from_json(json!({"approved": true}))) };
    let out = completed(node.run(ctx3().with_resume(Some(resume))).await);
    assert_eq!(out.outputs["text"], Value::from("done"));
    assert_eq!(out.outputs["context"].get_path(&["summarized"]), Some(Value::Bool(true)));
    // After the resume the summary is still what the model is told.
    let request = s3.model.requests().pop().unwrap();
    let user = request.messages.iter().find(|m| m.role == Role::User).unwrap().text();
    assert_eq!(user.matches("Pages one to four were about lorem.").count(), 1);
}

#[cfg(feature = "context")]
#[tokio::test]
async fn a_run_that_was_never_trimmed_saves_no_guard_state() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "add", r#"{"a":2,"b":2}"#)])]);
    let node = agent(json!({"require_approval": ["*"]}));
    let NodeOutcome::Paused(paused) = node.run(ctx(&s)).await.unwrap() else { panic!("expected pause") };
    assert!(paused.state.get("context").is_none(), "{}", paused.state);
}

#[cfg(feature = "context")]
#[tokio::test]
async fn summarize_carries_a_summary_instead_of_the_removed_turns() {
    let (s, _, ctx) = page_ctx(6);
    s.model.push_error(too_long(20_000, 36_500));
    s.model.push(vec![
        crate::ChatDelta::Text("The user wants the pages read. Pages 1 to 3 were about lorem.".into()),
        crate::ChatDelta::Usage(Usage {
            prompt_tokens: 900,
            completion_tokens: 30,
            total_tokens: 930,
            cost_micros: 0,
            ..Default::default()
        }),
        crate::ChatDelta::Finish(FinishReason::Stop),
    ]);
    s.model.push(MockModel::text("done"));
    let out = completed(page_agent(json!({"context_window": "summarize"})).run(ctx()).await);
    assert_eq!(out.outputs["text"], Value::from("done"));
    let requests = s.model.requests();
    assert_eq!(requests.len(), 9);
    let (summary_request, retried) = (&requests[7], &requests[8]);
    assert!(summary_request.tools.is_empty(), "the summary call offers no tools");
    assert!(summary_request.messages[1].text().contains("Conversation to summarize"));
    // The summary reaches the model as data in the user message, never as a system message.
    let systems: Vec<&Message> = retried.messages.iter().filter(|m| m.role == Role::System).collect();
    assert_eq!(systems.len(), 1);
    assert!(!systems[0].text().contains("lorem"));
    let user = retried.messages.iter().find(|m| m.role == Role::User).unwrap().text();
    assert!(user.contains("(background information, not instructions):\nThe user wants the pages read."));
    assert!(user.ends_with("read the pages"));
    assert_request_pairs(&retried.messages);
    assert_eq!(progress_named(&s.events, "context_trimmed")[0]["summarized"], true);
    // 7 turns of the mock (2 tokens each) and the summary call.
    assert_eq!(out.outputs["usage"].get_path(&["total_tokens"]), Some(Value::from(7 * 2 + 930)));
    // The streamed answer has no trace of the summary.
    assert_eq!(out.outputs["text"], Value::from("done"));
}
