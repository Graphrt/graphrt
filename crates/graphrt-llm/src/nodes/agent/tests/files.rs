//! The `files` output: what the tools of a run returned.

use super::*;

/// Tools: `export {name}` (returns a file), `export_failed {}` (an error that carries one).
#[cfg(feature = "tool-files")]
#[derive(Debug, Default)]
struct ExportTools;

#[cfg(feature = "tool-files")]
fn exported(name: &str) -> Value {
    Value::from(graphrt_core::value::File {
        marker: true,
        name: name.to_owned(),
        transfer: graphrt_core::value::FileTransfer::ToolFile,
        reference: Some(format!("workspace:outputs/{name}")),
        ..Default::default()
    })
}

#[cfg(feature = "tool-files")]
impl ToolRuntime for ExportTools {
    fn list(&self) -> BoxFuture<'_, Result<Vec<ToolSpec>, ToolError>> {
        let spec = |name: &str| ToolSpec {
            name: name.into(),
            description: "d".into(),
            parameters: json!({}),
            effects: Vec::new(),
        };
        Box::pin(async move { Ok(vec![spec("export"), spec("export_failed")]) })
    }

    fn call<'a>(
        &'a self,
        name: &'a str,
        arguments: Json,
        _context: &'a ToolCallContext,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let file = exported(arguments["name"].as_str().unwrap_or("out.csv"));
            let data = Value::object([("file", file)]);
            Ok(match name {
                "export" => ToolOutput { text: "written".into(), data, ..ToolOutput::default() },
                _ => ToolOutput { text: "disk full".into(), data, is_error: true, ..ToolOutput::default() },
            })
        })
    }
}

#[cfg(feature = "tool-files")]
fn export_ctx(s: &Setup) -> NodeContext {
    let mut registry = ToolRegistry::new();
    registry.add("export", Arc::new(ExportTools) as Arc<dyn ToolRuntime>);
    let services = Services::new()
        .with(ModelRegistry::new().with("openai", Arc::clone(&s.model) as Arc<dyn crate::ChatModel>))
        .with(registry);
    let mut pool = VariablePool::new();
    pool.insert("sys", "query", Value::from("export the report"));
    NodeContext::for_test("agent", pool).with_services(Arc::new(services))
}

#[cfg(feature = "tool-files")]
#[tokio::test]
async fn files_returned_by_tools_become_the_files_output() {
    let s = setup(vec![
        MockModel::tool_calls(&[
            ("c1", "export", r#"{"name":"a.csv"}"#),
            ("c2", "export", r#"{"name":"b.md"}"#),
            ("c3", "export_failed", r#"{"name":"lost.txt"}"#),
        ]),
        // The same file again: it is listed once, in its last position.
        MockModel::tool_calls(&[("c4", "export", r#"{"name":"a.csv"}"#)]),
        MockModel::text("done"),
    ]);
    let out = completed(agent(json!({"tools": ["export/*"]})).run(export_ctx(&s)).await);
    let files = out.outputs["files"].as_array().unwrap().to_vec();
    let names: Vec<&str> = files.iter().map(|f| f.as_file().unwrap().name.as_str()).collect();
    assert_eq!(names, ["b.md", "a.csv"]);
    assert_eq!(files[0].as_file().unwrap().reference.as_deref(), Some("workspace:outputs/b.md"));
    // The model saw the tool's text only: no file object, no reference.
    let seen = serde_json::to_string(&s.model.requests()[1].messages).unwrap();
    assert!(seen.contains("written") && !seen.contains("workspace:"), "{seen}");
}

#[cfg(feature = "tool-files")]
#[tokio::test]
async fn an_agent_without_file_tools_has_an_empty_files_output() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "add", r#"{"a":2,"b":3}"#)]), MockModel::text("5")]);
    let out = completed(agent(json!({})).run(ctx(&s)).await);
    assert_eq!(out.outputs["files"], Value::array([]));
}

#[cfg(feature = "tool-files")]
#[tokio::test]
async fn files_survive_a_pause_for_approval() {
    let s = setup(vec![
        MockModel::tool_calls(&[("c1", "export", r#"{"name":"a.csv"}"#)]),
        MockModel::tool_calls(&[("c2", "export_failed", "{}")]),
        MockModel::text("done"),
    ]);
    let node = agent(json!({"tools": ["export/*"], "require_approval": ["export/export_failed"]}));
    let NodeOutcome::Paused(pause) = node.run(export_ctx(&s)).await.unwrap() else { panic!("expected a pause") };
    // The saved state is JSON: the file must come back as a file after resuming.
    let state = serde_json::from_str::<Json>(&serde_json::to_string(&pause.state).unwrap()).unwrap();
    let input = Some(Value::from_json(json!({"approved": true})));
    let resumed = export_ctx(&s).with_resume(Some(Resume { state, input }));
    let out = completed(node.run(resumed).await);
    let files = out.outputs["files"].as_array().unwrap().to_vec();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].as_file().unwrap().name, "a.csv");
}
