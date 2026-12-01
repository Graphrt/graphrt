//! An agent's forced final turn against real models: the first turn calls a tool, the second
//! is the last iteration (tools declared, calls forbidden, `FINAL_TURN_INSTRUCTION` sent), and
//! the answer must use what the tool returned. gpt-5.4 deployments on Azure OpenAI answered
//! "I can't fetch live weather data" here before the instruction.
//!
//! Opt-in twice, as the other live tests: `GRAPHRT_LIVE_PROVIDERS=1`, and per target its
//! credentials; a target without them prints a skip line. Two requests per model, at most
//! 120 output tokens each.
//!
//! | Target | Credentials | Models |
//! |---|---|---|
//! | OpenAI | `OPENAI_API_KEY` | `GRAPHRT_LIVE_OPENAI_MODELS` (comma-separated, default `gpt-4o-mini`) |
//! | Azure OpenAI | `AZURE_OPENAI_ENDPOINT` + `AZURE_OPENAI_API_KEY` | `GRAPHRT_LIVE_AZURE_OPENAI_DEPLOYMENTS` (default `gpt-4.1-mini`) |
//! | AWS Bedrock (feature `bedrock`) | see `live_bedrock/mod.rs` | `GRAPHRT_LIVE_BEDROCK_MODELS` (default Claude Haiku 4.5 and Claude Sonnet 4.6) |
//!
//! ```sh
//! GRAPHRT_LIVE_PROVIDERS=1 OPENAI_API_KEY=... cargo test -p graphrt-llm --test live_final_turn -- --nocapture
//! ```

#![cfg(feature = "openai")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing, clippy::print_stdout)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures::StreamExt;
use graphrt_core::Workflow;
use graphrt_core::engine::{Engine, RunInput};
use graphrt_core::event::Event;
use graphrt_core::graph::Graph;
use graphrt_core::node::{Registry, Services};
use graphrt_core::tool::{ToolOutput, ToolRegistry, ToolSpec};
use graphrt_core::tool_node::NativeTools;
use graphrt_llm::ModelRegistry;
use serde_json::{Value as Json, json};

mod live_bedrock;

const LIVE_SWITCH: &str = "GRAPHRT_LIVE_PROVIDERS";

fn names(variable: &str, default: &str) -> Vec<String> {
    let listed = std::env::var(variable).ok().filter(|names| !names.trim().is_empty());
    listed
        .as_deref()
        .unwrap_or(default)
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .collect()
}

fn read(name: &str) -> Option<(String, String)> {
    std::env::var(name).ok().filter(|value| !value.is_empty()).map(|value| (name.to_owned(), value))
}

/// Runs the agent once on `provider`/`model`; returns its answer and why it stopped.
async fn run(registry: &ModelRegistry, provider: &str, model: &str, secrets: &[String]) -> (String, String, usize) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let weather = ToolSpec {
        name: "weather".into(),
        description: "The current weather of a city".into(),
        parameters: json!({"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]}),
        effects: Vec::new(),
    };
    let tools = NativeTools::new().with(weather, move |_args: Json| {
        counted.fetch_add(1, Ordering::SeqCst);
        async move { Ok(ToolOutput::text("Oslo: 4 degrees Celsius, clear sky.")) }
    });
    let mut tool_registry = ToolRegistry::new();
    tool_registry.add("live", Arc::new(tools));
    let mut nodes = Registry::with_builtins();
    graphrt_llm::register(&mut nodes);
    let doc = json!({"graph": {"nodes": [
        {"id": "start", "type": "start"},
        {"id": "desk", "type": "agent",
         "model": {"provider": provider, "name": model, "completion_params": {"max_tokens": 120}},
         "instruction": "You answer questions about the weather. Always check it with the weather tool first.",
         "query": "What is the weather in Oslo right now?", "tools": ["live/weather"], "max_iterations": 2},
        {"id": "end", "type": "end", "outputs": [
            {"variable": "text", "value_selector": ["desk", "text"]},
            {"variable": "stopped_reason", "value_selector": ["desk", "stopped_reason"]}]}],
        "edges": [{"source": "start", "target": "desk"}, {"source": "desk", "target": "end"}]}});
    let graph = Arc::new(Graph::build(Workflow::from_value(doc).unwrap(), &nodes).unwrap());
    let services = Services::new().with(registry.clone()).with(tool_registry);
    let events: Vec<Event> = Engine::new(graph).with_services(services).run(RunInput::new()).collect().await;
    let scrub = |text: String| secrets.iter().fold(text, |text, secret| text.replace(secret.as_str(), "<secret>"));
    let Some(Event::RunSucceeded { outputs, .. }) = events.last() else {
        panic!("{provider}/{model}: {}", scrub(format!("{:?}", events.last())));
    };
    let text = outputs.get("text").map(|v| v.to_text()).unwrap_or_default();
    let stopped = outputs.get("stopped_reason").map(|v| v.to_text()).unwrap_or_default();
    (text, stopped, calls.load(Ordering::SeqCst))
}

async fn check_all(provider: &str, models: Vec<String>, vars: Vec<(String, String)>) {
    let registry = ModelRegistry::from_vars(&vars).unwrap();
    let secrets: Vec<String> = vars.iter().map(|(_, value)| value.clone()).collect();
    check_models(&registry, provider, models, &secrets).await;
}

async fn check_models(registry: &ModelRegistry, provider: &str, models: Vec<String>, secrets: &[String]) {
    for model in models {
        let (text, stopped, calls) = run(registry, provider, &model, secrets).await;
        println!("[{provider}/{model}] stopped: {stopped}, tool calls: {calls}, answer: {text}");
        assert_eq!(calls, 1, "[{provider}/{model}] the first turn calls the tool once");
        assert_eq!(stopped, "max_iterations", "[{provider}/{model}] the second turn is the forced final one");
        assert!(text.contains('4'), "[{provider}/{model}] the final answer must use the tool result: {text}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn openai_final_turn_answers_from_the_tool_result_live() {
    let Some(key) = read("OPENAI_API_KEY").filter(|_| std::env::var(LIVE_SWITCH).ok().as_deref() == Some("1")) else {
        println!("skipping live final turn test on OpenAI (set {LIVE_SWITCH}=1 and OPENAI_API_KEY)");
        return;
    };
    check_all("openai", names("GRAPHRT_LIVE_OPENAI_MODELS", "gpt-4o-mini"), vec![key]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn azure_openai_final_turn_answers_from_the_tool_result_live() {
    let vars: Vec<(String, String)> =
        ["AZURE_OPENAI_ENDPOINT", "AZURE_OPENAI_API_KEY"].iter().filter_map(|name| read(name)).collect();
    if std::env::var(LIVE_SWITCH).ok().as_deref() != Some("1") || vars.len() != 2 {
        println!(
            "skipping live final turn test on Azure OpenAI (set {LIVE_SWITCH}=1, AZURE_OPENAI_ENDPOINT and AZURE_OPENAI_API_KEY)"
        );
        return;
    }
    check_all("azure-openai", names("GRAPHRT_LIVE_AZURE_OPENAI_DEPLOYMENTS", "gpt-4.1-mini"), vars).await;
}

#[cfg(feature = "bedrock")]
#[tokio::test(flavor = "multi_thread")]
async fn bedrock_final_turn_answers_from_the_tool_result_live() {
    let Some(live) = live_bedrock::LiveBedrock::from_env("final turn") else { return };
    let defaults = format!("{},{}", live_bedrock::FAST_MODEL, live_bedrock::QUALITY_MODEL);
    // Credentials are signed into a header, never part of an error: nothing to scrub.
    check_models(&live.registry(), live_bedrock::PROVIDER, names("GRAPHRT_LIVE_BEDROCK_MODELS", &defaults), &[]).await;
}
