//! Tools and models through the recording wrappers, with fakes behind them.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures::future::BoxFuture;
use graphrt_core::tool::{ToolCallContext, ToolError, ToolOutput, ToolRegistry, ToolRuntime, ToolSpec};
use graphrt_llm::mock::MockModel;
use graphrt_llm::registry::ModelRegistry;
use graphrt_llm::types::{ChatRequest, Message, collect};
use graphrt_record::{Kind, Mode, Recording, Rules, Session, instrument_models, instrument_tools};
use serde_json::json;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-record-{name}-{}", std::process::id()));
    let _fresh = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("rec.jsonl")
}

fn open(path: &std::path::Path, mode: Mode) -> Arc<Session> {
    Session::open(path, mode, Rules::new(&[], &[]), Some("test")).unwrap()
}

#[derive(Debug, Default)]
struct Echo {
    calls: AtomicUsize,
}

impl ToolRuntime for Echo {
    fn list(&self) -> BoxFuture<'_, Result<Vec<ToolSpec>, ToolError>> {
        Box::pin(async { Ok(vec![ToolSpec::new("echo", "echoes", json!({"type": "object"}))]) })
    }

    fn call<'a>(
        &'a self,
        name: &'a str,
        arguments: serde_json::Value,
        _: &'a ToolCallContext,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move {
            if name == "fail" {
                return Ok(ToolOutput::error("boom"));
            }
            Ok(ToolOutput::text(format!("{arguments} #{n}")))
        })
    }
}

fn registry(echo: &Arc<Echo>) -> ToolRegistry {
    let mut registry = ToolRegistry::new();
    registry.add("demo", echo.clone() as Arc<dyn ToolRuntime>);
    registry
}

async fn call(tools: &ToolRegistry, name: &str, arguments: serde_json::Value) -> Result<ToolOutput, ToolError> {
    tools.get("demo").unwrap().call(name, arguments, ToolCallContext::empty()).await
}

#[tokio::test]
async fn tools_are_recorded_then_replayed_once_each_and_misses_name_the_difference() {
    let path = scratch("tools");
    let echo = Arc::new(Echo::default());
    let recorder = open(&path, Mode::Record);
    let tools = instrument_tools(&registry(&echo), &recorder);
    assert_eq!(tools.get("demo").unwrap().list().await.unwrap().len(), 1);
    let first = call(&tools, "echo", json!({"q": "a"})).await.unwrap();
    let second = call(&tools, "echo", json!({"q": "a"})).await.unwrap();
    let failed = call(&tools, "fail", json!({})).await.unwrap();
    assert_eq!((first.text.as_str(), second.text.as_str()), (r#"{"q":"a"} #1"#, r#"{"q":"a"} #2"#));
    assert!(failed.is_error);
    assert_eq!(recorder.finish().recorded, 4);

    // Replay: the same answers in the same order, the real tool is never called.
    let echo = Arc::new(Echo::default());
    let player = open(&path, Mode::Replay);
    let tools = instrument_tools(&registry(&echo), &player);
    assert_eq!(tools.get("demo").unwrap().list().await.unwrap()[0].name, "echo");
    assert_eq!(call(&tools, "echo", json!({"q": "a"})).await.unwrap().text, first.text);
    assert_eq!(call(&tools, "echo", json!({"q": "a"})).await.unwrap().text, second.text);
    assert!(call(&tools, "fail", json!({})).await.unwrap().is_error);
    assert_eq!(echo.calls.load(Ordering::SeqCst), 0);

    let exhausted = call(&tools, "echo", json!({"q": "a"})).await.unwrap_err().to_string();
    assert!(exhausted.contains("already replayed"), "{exhausted}");
    let changed = call(&tools, "echo", json!({"q": "b"})).await.unwrap_err().to_string();
    assert!(changed.contains("q: recorded") || changed.contains("arguments.q: recorded"), "{changed}");
    assert!(changed.contains("\"a\"") && changed.contains("\"b\""), "{changed}");
    let other = call(&tools, "other", json!({})).await.unwrap_err().to_string();
    assert!(other.contains("no tool call of this target") || other.contains("has no tool call"), "{other}");
    let summary = player.finish();
    assert_eq!(summary.misses.len(), 3, "every miss is kept for the end of the run");
    assert_eq!(echo.calls.load(Ordering::SeqCst), 0, "a miss never calls the real tool");
}

#[tokio::test]
async fn a_provider_the_run_does_not_have_is_served_from_the_recording() {
    let path = scratch("standin");
    let echo = Arc::new(Echo::default());
    let recorder = open(&path, Mode::Record);
    let tools = instrument_tools(&registry(&echo), &recorder);
    call(&tools, "echo", json!({"q": "a"})).await.unwrap();

    let player = open(&path, Mode::Replay);
    let tools = instrument_tools(&ToolRegistry::new(), &player);
    let output = call(&tools, "echo", json!({"q": "a"})).await.unwrap();
    assert_eq!(output.text, r#"{"q":"a"} #1"#);
    let miss = call(&tools, "echo", json!({"q": "z"})).await.unwrap_err().to_string();
    assert!(miss.contains("no recorded tool call"), "{miss}");
}

#[tokio::test]
async fn auto_serves_what_it_has_and_appends_the_rest() {
    let path = scratch("auto");
    let echo = Arc::new(Echo::default());
    let recorder = open(&path, Mode::Record);
    call(&instrument_tools(&registry(&echo), &recorder), "echo", json!({"q": "a"})).await.unwrap();
    drop(recorder);

    let echo = Arc::new(Echo::default());
    let auto = open(&path, Mode::Auto);
    let tools = instrument_tools(&registry(&echo), &auto);
    assert_eq!(call(&tools, "echo", json!({"q": "a"})).await.unwrap().text, r#"{"q":"a"} #1"#);
    assert_eq!(echo.calls.load(Ordering::SeqCst), 0, "served");
    assert_eq!(call(&tools, "echo", json!({"q": "new"})).await.unwrap().text, r#"{"q":"new"} #1"#);
    assert_eq!(echo.calls.load(Ordering::SeqCst), 1, "made for real");
    let summary = auto.finish();
    assert_eq!((summary.served, summary.recorded, summary.misses.len()), (1, 1, 0));
    let recording = Recording::load(&path).unwrap();
    let targets: Vec<&str> = recording.of_kind(Kind::Tool).map(|e| e.target.as_str()).collect();
    assert_eq!(targets, ["demo/echo", "demo/echo"]);
    assert_eq!(recording.entries.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2], "numbered in file order");
}

#[tokio::test]
async fn models_are_recorded_and_replayed_with_their_chunks_and_usage() {
    let path = scratch("models");
    let upstream = Arc::new(MockModel::new(vec![MockModel::text("Hello")]));
    let mut models = ModelRegistry::new();
    models.add("mock", upstream.clone());
    instrument_models(&mut models, &open(&path, Mode::Record));
    let request = || ChatRequest::new("m", vec![Message::user("hi")]);
    let recorded = collect(models.get("mock").unwrap().chat(request()).await.unwrap(), |_| {}).await.unwrap();
    assert_eq!(recorded.text, "Hello");

    // No provider at all in this run: the recording stands in for it.
    let mut models = ModelRegistry::new();
    instrument_models(&mut models, &open(&path, Mode::Replay));
    let replayed = collect(models.get("mock").unwrap().chat(request()).await.unwrap(), |_| {}).await.unwrap();
    assert_eq!((replayed.text.as_str(), replayed.usage.total_tokens), ("Hello", recorded.usage.total_tokens));
    assert_eq!(upstream.requests().len(), 1);
    let Err(miss) = models.get("mock").unwrap().chat(ChatRequest::new("m", vec![Message::user("bye")])).await else {
        panic!("a request that was not recorded must fail");
    };
    assert!(miss.to_string().contains("no recorded model call"), "{miss}");
    assert!(miss.to_string().contains("hi") && miss.to_string().contains("bye"), "{miss}");
}

#[test]
fn a_replay_of_a_missing_or_foreign_file_says_what_to_do() {
    let path = scratch("missing");
    let error = Session::open(&path, Mode::Replay, Rules::new(&[], &[]), None).unwrap_err().to_string();
    assert!(error.contains("does not exist") && error.contains("--record"), "{error}");
    std::fs::write(&path, "{\"hello\":1}\n").unwrap();
    let error = Session::open(&path, Mode::Replay, Rules::new(&[], &[]), None).unwrap_err().to_string();
    assert!(error.contains("header"), "{error}");
}
