//! Tool turns: results, images, repaired calls and the iteration limit.

use super::*;

#[tokio::test]
async fn ui_blocks_of_tool_results_become_the_ui_output_but_never_reach_the_model() {
    let s = setup(vec![
        MockModel::tool_calls(&[("c1", "chart", "{}"), ("c2", "broken_chart", "{}")]),
        MockModel::text("Here is your chart."),
    ]);
    let out = completed(agent(json!({"tools": ["screen/*"]})).run(ctx(&s)).await);
    let ui = out.outputs["ui"].as_array().unwrap().to_vec();
    assert_eq!(ui.len(), 1, "only the successful tool's block: {ui:?}");
    assert_eq!(graphrt_core::ui::ui_block_kind(&ui[0]), Some("chart"));
    let log = out.outputs["tool_calls"].to_json();
    assert!(!log.to_string().contains("$ui"), "the log does not repeat the blocks: {log}");
    let second = &s.model.requests()[1].messages;
    assert!(!format!("{second:?}").contains("$ui"), "blocks are not sent to the model");
}

#[tokio::test]
async fn loops_until_answer() {
    let s = setup(vec![
        MockModel::tool_calls(&[("c1", "add", r#"{"a":2,"b":3}"#), ("c2", "fail", "{}")]),
        MockModel::text("The answer is 5."),
    ]);
    let out = completed(agent(json!({})).run(ctx(&s)).await);
    assert_eq!(out.outputs["text"], Value::from("The answer is 5."));
    assert_eq!(out.outputs["iterations"], Value::Int(2));
    let log = out.outputs["tool_calls"].as_array().unwrap().to_vec();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].get_path(&["result"]), Some(Value::from("5")));
    assert_eq!(log[1].get_path(&["is_error"]), Some(Value::Bool(true)));
    assert_eq!(out.usage.unwrap().total_tokens, 4);

    let requests = s.model.requests();
    assert_eq!(requests[0].tools.len(), 2);
    let second = &requests[1].messages;
    assert_eq!(second[0].role, Role::System);
    assert_eq!(second[2].tool_calls.len(), 2);
    assert_eq!(second[3].tool_call_id.as_deref(), Some("c1"));
    assert_eq!(second[3].text(), "5");
    assert!(second[4].text().contains("broken"));

    let progress: Vec<String> = s
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            Event::NodeProgress { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(progress, ["agent_step", "tool_call", "tool_call", "tool_result", "tool_result", "agent_step"]);
}

/// Tool `image_resize {path*, max_width* (integer), overwrite (boolean)}` that records
/// the arguments it got.
#[derive(Debug, Default)]
struct ImageTools {
    arguments: Mutex<Vec<Json>>,
}

impl ToolRuntime for ImageTools {
    fn list(&self) -> BoxFuture<'_, Result<Vec<ToolSpec>, ToolError>> {
        Box::pin(async {
            Ok(vec![ToolSpec {
                name: "image_resize".into(),
                description: "resize a picture".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "max_width": {"type": "integer", "description": "Largest width in pixels"},
                        "overwrite": {"type": "boolean"}
                    },
                    "required": ["path", "max_width"]
                }),
                effects: Vec::new(),
            }])
        })
    }

    fn call<'a>(
        &'a self,
        _name: &'a str,
        arguments: Json,
        _context: &'a ToolCallContext,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        self.arguments.lock().unwrap().push(arguments.clone());
        Box::pin(async move {
            Ok(match arguments["max_width"].as_i64() {
                Some(width) => ToolOutput::text(format!("resized to {width} px")),
                None => ToolOutput::error("invalid arguments: max_width must be an integer"),
            })
        })
    }
}

fn image_ctx(model: &Arc<MockModel>, tools: &Arc<ImageTools>) -> NodeContext {
    let mut tool_registry = ToolRegistry::new();
    tool_registry.add("image", Arc::clone(tools) as Arc<dyn ToolRuntime>);
    let services = Services::new()
        .with(ModelRegistry::new().with("openai", Arc::clone(model) as Arc<dyn crate::ChatModel>))
        .with(tool_registry);
    let mut pool = VariablePool::new();
    pool.insert("sys", "query", Value::from("make it 400 px wide"));
    NodeContext::for_test("agent", pool).with_services(Arc::new(services))
}

fn image_agent() -> AgentNode {
    let config = json!({"model": {"provider": "openai", "name": "gpt"}, "tools": ["image/*"]});
    AgentNode::from_doc(&NodeDoc::new("agent", "agent", config)).unwrap()
}

#[tokio::test]
async fn arguments_are_put_into_the_types_the_tool_asks_for() {
    let model = Arc::new(MockModel::new(vec![
        MockModel::tool_calls(&[("c1", "image_resize", r#"{"path": "a.png", "width": "400", "overwrite": "false"}"#)]),
        MockModel::text("Done."),
    ]));
    let tools = Arc::new(ImageTools::default());

    let out = completed(image_agent().run(image_ctx(&model, &tools)).await);

    assert_eq!(out.outputs["text"], Value::from("Done."));
    assert_eq!(*tools.arguments.lock().unwrap(), [json!({"path": "a.png", "max_width": 400, "overwrite": false})]);
}

#[tokio::test]
async fn a_call_written_as_text_is_made() {
    let written =
        "Sure.\n```json\n{\"name\": \"resize\", \"parameters\": {\"path\": \"a.png\", \"max_width\": 400}}\n```";
    let model = Arc::new(MockModel::new(vec![MockModel::text(written), MockModel::text("Resized to 400 px.")]));
    let tools = Arc::new(ImageTools::default());

    let out = completed(image_agent().run(image_ctx(&model, &tools)).await);

    assert_eq!(*tools.arguments.lock().unwrap(), [json!({"path": "a.png", "max_width": 400})]);
    assert_eq!(out.outputs["iterations"], Value::Int(2));
    let second = &model.requests()[1].messages;
    let assistant = second.iter().find(|message| !message.tool_calls.is_empty()).unwrap();
    assert_eq!(assistant.tool_calls[0].name, "image_resize");
    assert!(out.outputs["text"].as_str().unwrap().ends_with("Resized to 400 px."));
}

#[tokio::test]
async fn a_call_written_as_a_command_is_made() {
    let written = "I use this command: `resize --max-width 400 a.png`";
    let model = Arc::new(MockModel::new(vec![MockModel::text(written), MockModel::text("Resized to 400 px.")]));
    let tools = Arc::new(ImageTools::default());

    let out = completed(image_agent().run(image_ctx(&model, &tools)).await);

    // The written "400" is put into the integer the schema asks for.
    assert_eq!(*tools.arguments.lock().unwrap(), [json!({"path": "a.png", "max_width": 400})]);
    assert_eq!(out.outputs["iterations"], Value::Int(2));
    assert!(out.outputs["text"].as_str().unwrap().ends_with("Resized to 400 px."));
}

#[tokio::test]
async fn a_call_without_a_required_argument_is_asked_again_once() {
    let model = Arc::new(MockModel::new(vec![
        MockModel::tool_calls(&[("c1", "image_resize", r#"{"path": "a.png"}"#)]),
        MockModel::tool_calls(&[("c2", "image_resize", r#"{"path": "a.png"}"#)]),
        MockModel::text("I could not resize it."),
    ]));
    let tools = Arc::new(ImageTools::default());

    let out = completed(image_agent().run(image_ctx(&model, &tools)).await);

    let log = out.outputs["tool_calls"].as_array().unwrap().to_vec();
    let first_result = log[0].get_path(&["result"]).unwrap();
    assert!(first_result.as_str().unwrap().contains("`max_width` (Largest width in pixels)"), "{first_result:?}");
    // Asked once; the second call reaches the tool, which answers for itself.
    assert_eq!(tools.arguments.lock().unwrap().len(), 1);
    assert!(log[1].get_path(&["result"]).unwrap().as_str().unwrap().contains("invalid arguments"));
}

pub(super) fn tool_results(s: &Setup) -> Vec<Value> {
    let events = s.events.lock().unwrap();
    let results = events.iter().filter_map(|e| match e {
        Event::NodeProgress { name, data, .. } if name == "tool_result" => Some(data.clone()),
        _ => None,
    });
    results.collect()
}

#[tokio::test]
async fn tool_results_carry_text_only_when_the_host_captures_content() {
    let responses = || vec![MockModel::tool_calls(&[("c1", "add", r#"{"a":2,"b":3}"#)]), MockModel::text("5")];
    let s = setup(responses());
    completed(agent(json!({})).run(ctx(&s)).await);
    assert_eq!(tool_results(&s)[0].get_path(&["result"]), None);

    let s = setup(responses());
    let base = ctx(&s);
    let services = (*base.services).clone().with(graphrt_core::node::CaptureContent);
    completed(agent(json!({})).run(base.with_services(Arc::new(services))).await);
    assert_eq!(tool_results(&s)[0].get_path(&["result"]), Some(Value::from("5")));
}

#[tokio::test]
async fn tool_images_reach_the_model() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "screenshot", "{}")]), MockModel::text("a login form")]);
    let out = completed(agent(json!({"tools": ["screen/*"]})).run(ctx(&s)).await);
    let requests = s.model.requests();
    let result = &requests[1].messages[3];
    assert_eq!(result.role, Role::Tool);
    assert_eq!(result.text(), "800x600");
    assert_eq!(
        result.images().cloned().collect::<Vec<_>>(),
        vec![ContentPart::Image { url: "data:image/png;base64,aGVsbG8=".into(), detail: None }]
    );
    let log = out.outputs["tool_calls"].as_array().unwrap().to_vec();
    assert_eq!(log[0].get_path(&["images"]), Some(Value::Int(1)));
    let reported = s.events.lock().unwrap().iter().find_map(|e| match e {
        Event::NodeProgress { name, data, .. } if name == "tool_result" => data.get_path(&["images"]),
        _ => None,
    });
    assert_eq!(reported, Some(Value::Int(1)));
}

#[tokio::test]
async fn invalid_tool_images_are_dropped_with_a_note() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "bad_image", "{}")]), MockModel::text("ok")]);
    completed(agent(json!({"tools": ["screen/*"]})).run(ctx(&s)).await);
    let result = &s.model.requests()[1].messages[3];
    assert_eq!(result.images().count(), 0);
    assert!(
        result.text().starts_with("odd\n[images dropped: image #0: image media type `image/bmp`"),
        "{}",
        result.text()
    );
}

#[tokio::test]
async fn captured_tool_result_text_matches_what_the_model_sees() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "bad_image", "{}")]), MockModel::text("ok")]);
    let base = ctx(&s);
    let services = (*base.services).clone().with(graphrt_core::node::CaptureContent);
    let out = completed(agent(json!({"tools": ["screen/*"]})).run(base.with_services(Arc::new(services))).await);
    let seen_by_model = s.model.requests()[1].messages[3].text();
    assert!(seen_by_model.contains("[images dropped:"), "{seen_by_model}");
    let reported = tool_results(&s)[0].get_path(&["result"]);
    assert_eq!(reported, Some(Value::from(seen_by_model.clone())), "progress event");
    let log = out.outputs["tool_calls"].as_array().unwrap().to_vec();
    assert_eq!(log[0].get_path(&["result"]), Some(Value::from(seen_by_model)), "tool_calls output");
}

#[tokio::test]
async fn keep_tool_images_prunes_older_screenshots() {
    let s = setup(vec![
        MockModel::tool_calls(&[("c1", "screenshot", "{}")]),
        MockModel::tool_calls(&[("c2", "screenshot", "{}")]),
        MockModel::tool_calls(&[("c3", "screenshot", "{}")]),
        MockModel::text("done"),
    ]);
    completed(agent(json!({"tools": ["screen/*"], "keep_tool_images": 2})).run(ctx(&s)).await);
    let last = s.model.requests().last().cloned().unwrap();
    let results: Vec<&Message> = last.messages.iter().filter(|m| m.role == Role::Tool).collect();
    assert_eq!(results.iter().map(|m| m.images().count()).collect::<Vec<_>>(), [0, 1, 1]);
    assert_eq!(results[0].text(), "800x600\n[1 image removed from history]");
    // The second request still had every image (only two existed).
    let second = &s.model.requests()[2];
    assert_eq!(second.messages.iter().map(|m| m.images().count()).sum::<usize>(), 2);
}

fn four_screenshots() -> Vec<Vec<crate::ChatDelta>> {
    vec![
        MockModel::tool_calls(&[("c1", "screenshot", "{}")]),
        MockModel::tool_calls(&[("c2", "screenshot", "{}")]),
        MockModel::tool_calls(&[("c3", "screenshot", "{}")]),
        MockModel::tool_calls(&[("c4", "screenshot", "{}")]),
        MockModel::text("done"),
    ]
}

fn images_per_tool_result(s: &Setup) -> Vec<usize> {
    let last = s.model.requests().last().cloned().unwrap();
    last.messages.iter().filter(|m| m.role == Role::Tool).map(|m| m.images().count()).collect()
}

#[tokio::test]
async fn keep_tool_images_defaults_to_the_last_three() {
    let s = setup(four_screenshots());
    completed(agent(json!({"tools": ["screen/*"]})).run(ctx(&s)).await);
    assert_eq!(images_per_tool_result(&s), [0, 1, 1, 1]);
}

#[tokio::test]
async fn keep_tool_images_null_keeps_every_image() {
    let s = setup(four_screenshots());
    completed(agent(json!({"tools": ["screen/*"], "keep_tool_images": null})).run(ctx(&s)).await);
    assert_eq!(images_per_tool_result(&s), [1, 1, 1, 1]);
}

#[tokio::test]
async fn last_iteration_keeps_tools_but_forbids_calls() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "add", r#"{"a":1,"b":1}"#)]), MockModel::text("2")]);
    let out = completed(agent(json!({"max_iterations": 2})).run(ctx(&s)).await);
    assert_eq!(out.outputs["text"], Value::from("2"));
    assert_eq!(out.outputs["stopped_reason"], Value::from("max_iterations"));
    let requests = s.model.requests();
    assert_eq!(requests[0].tool_choice, Some(ToolChoice::Auto));
    assert!(!requests[1].tools.is_empty(), "tool definitions stay for the history's tool calls");
    assert_eq!(requests[1].tool_choice, Some(ToolChoice::None));
    // The final turn also says it in words, after the tool result, and only that turn does.
    let last = requests[1].messages.last().unwrap();
    assert_eq!((last.role, last.text()), (Role::System, crate::nodes::common::FINAL_TURN_INSTRUCTION.to_owned()));
    assert_eq!(requests[1].messages[requests[1].messages.len() - 2].role, Role::Tool);
    assert!(requests[0].messages.iter().all(|m| m.text() != crate::nodes::common::FINAL_TURN_INSTRUCTION));
}

#[tokio::test]
async fn malformed_arguments_are_reported_back_to_the_model() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "add", r#"{"a":2,"#)]), MockModel::text("sorry")]);
    let out = completed(agent(json!({})).run(ctx(&s)).await);
    assert!(s.tools.calls.lock().unwrap().is_empty(), "malformed calls never run");
    let log = out.outputs["tool_calls"].as_array().unwrap().to_vec();
    assert_eq!(log[0].get_path(&["arguments"]), Some(Value::from(r#"{"a":2,"#)));
    assert_eq!(log[0].get_path(&["is_error"]), Some(Value::Bool(true)));
    let second = &s.model.requests()[1];
    assert_eq!(second.messages[2].tool_calls[0].arguments, "{}", "history never replays malformed JSON");
    assert!(second.messages[3].text().contains("invalid JSON arguments"));
}

#[tokio::test]
async fn per_turn_limit_rejects_extra_calls() {
    let s = setup(vec![
        MockModel::tool_calls(&[("c1", "add", r#"{"a":1,"b":1}"#), ("c2", "add", r#"{"a":2,"b":2}"#)]),
        MockModel::text("ok"),
    ]);
    let out = completed(agent(json!({"max_tool_calls_per_turn": 1, "parallel_tool_calls": false})).run(ctx(&s)).await);
    assert_eq!(s.tools.calls.lock().unwrap().len(), 1);
    let log = out.outputs["tool_calls"].as_array().unwrap().to_vec();
    assert_eq!(log[0].get_path(&["is_error"]), Some(Value::Bool(true)));
}
