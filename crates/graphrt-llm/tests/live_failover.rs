//! Live failover from OpenAI to Azure OpenAI (opt-in, real keys, small cost).
//!
//! ```sh
//! OPENAI_API_KEY=... AZURE_OPENAI_ENDPOINT=... AZURE_OPENAI_API_KEY=... \
//! AZURE_OPENAI_CHAT_DEPLOYMENT=<deployment> \
//!   cargo test -p graphrt-llm --test live_failover -- --ignored --nocapture
//! ```
//!
//! An OpenAI outage is simulated by pointing the `openai` provider at a local
//! server answering 503 (the real key is still sent only to that local server
//! in that case, never logged). `GRAPHRT_LIVE_OPENAI_MODEL` (default
//! `gpt-4o-mini`) picks the OpenAI model.

#![cfg(all(feature = "openai", feature = "mock"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing, clippy::print_stdout)]

use std::sync::Arc;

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
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

fn openai_model() -> String {
    var("GRAPHRT_LIVE_OPENAI_MODEL").unwrap_or_else(|| "gpt-4o-mini".into())
}

/// A local server answering every request with 503.
async fn outage() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 65536];
                let _ = socket.read(&mut buf).await;
                let body = r#"{"error":{"message":"simulated outage"}}"#;
                let reply = format!(
                    "HTTP/1.1 503 Service Unavailable\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    format!("http://{addr}/v1")
}

/// Providers from the environment, with `openai` overridden by `openai_base`/`openai_key`.
fn models(openai_base: Option<String>, openai_key: Option<String>) -> Option<ModelRegistry> {
    let mut vars = Vec::new();
    for name in ["AZURE_OPENAI_ENDPOINT", "AZURE_OPENAI_API_KEY"] {
        vars.push((name.to_owned(), var(name)?));
    }
    vars.push(("OPENAI_API_KEY".to_owned(), openai_key.or_else(|| var("OPENAI_API_KEY"))?));
    if let Some(base) = openai_base {
        vars.push(("OPENAI_BASE_URL".to_owned(), base));
    }
    Some(ModelRegistry::from_vars(&vars).unwrap())
}

fn graph(node: Json) -> Arc<Graph> {
    let id = node["id"].as_str().unwrap().to_owned();
    let doc = json!({"graph": {
        "nodes": [
            {"id": "start", "type": "start"},
            node,
            {"id": "end", "type": "end", "outputs": [{"variable": "text", "value_selector": [id, "text"]}]}
        ],
        "edges": [{"source": "start", "target": id}, {"source": id, "target": "end"}]
    }});
    let mut registry = Registry::with_builtins();
    graphrt_llm::register(&mut registry);
    Arc::new(Graph::build(Workflow::from_value(doc).unwrap(), &registry).unwrap())
}

fn model(deployment: &str) -> Json {
    json!({"provider": "openai", "name": openai_model(), "completion_params": {"temperature": 0},
           "fallbacks": [{"provider": "azure-openai", "name": deployment}]})
}

fn tools() -> ToolRegistry {
    let spec = ToolSpec {
        name: "order_status".into(),
        description: "Status of an order by its number".into(),
        parameters: json!({"type": "object", "properties": {"order": {"type": "string"}}, "required": ["order"]}),
        effects: Vec::new(),
    };
    let native = NativeTools::new().with(spec, |args: Json| async move {
        Ok(ToolOutput::text(format!("order {} shipped on 12 March", args["order"].as_str().unwrap_or("?"))))
    });
    let mut registry = ToolRegistry::new();
    registry.add("shop", Arc::new(native));
    registry
}

async fn run(node: Json, models: ModelRegistry, query: &str) -> Vec<Event> {
    let engine = Engine::new(graph(node)).with_services(Services::new().with(models).with(tools()));
    engine.run(RunInput::new().sys("query", query)).collect().await
}

fn text(events: &[Event]) -> Result<String, String> {
    match events.last() {
        Some(Event::RunSucceeded { outputs, .. }) => Ok(outputs["text"].to_text()),
        Some(Event::RunFailed { error, .. }) => Err(error.clone()),
        other => Err(format!("{other:?}")),
    }
}

fn failovers(events: &[Event]) -> Vec<Json> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::NodeProgress { name, data, .. } if name == "model_failover" => Some(data.to_json()),
            _ => None,
        })
        .collect()
}

fn chunks(events: &[Event]) -> usize {
    events.iter().filter(|e| matches!(e, Event::NodeChunk { .. })).count()
}

fn assert_no_keys(events: &[Event]) {
    let text = format!("{events:?}");
    for name in ["OPENAI_API_KEY", "AZURE_OPENAI_API_KEY"] {
        if let Some(key) = var(name) {
            assert!(!text.contains(&key), "{name} is in the events");
        }
    }
}

fn deployment() -> Option<String> {
    var("AZURE_OPENAI_CHAT_DEPLOYMENT")
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs OPENAI_API_KEY and Azure OpenAI credentials"]
async fn live_openai_outage_fails_over_to_azure_with_tool_calls_and_streaming() {
    let (Some(deployment), Some(models)) = (deployment(), models(Some(outage().await), None)) else {
        panic!("set OPENAI_API_KEY, AZURE_OPENAI_ENDPOINT, AZURE_OPENAI_API_KEY and AZURE_OPENAI_CHAT_DEPLOYMENT");
    };

    // Agent with a tool: every turn fails over to Azure.
    let agent = json!({"id": "agent", "type": "agent", "query": "{{#sys.query#}}", "tools": ["shop/order_status"],
        "instruction": "Answer in one short sentence. Use the tool for order questions.", "model": model(&deployment)});
    let events = run(agent, models.clone(), "When did order A-17 ship?").await;
    let answer = text(&events).unwrap();
    println!("agent answer (via Azure): {answer}");
    assert!(answer.contains("12") || answer.to_lowercase().contains("march"), "{answer}");
    let reports = failovers(&events);
    println!("failover reports: {reports:?}");
    assert!(reports.len() >= 2, "a tool turn and the answer turn");
    assert!(reports.iter().all(|r| r["provider"] == "azure-openai" && r["failed"][0]["provider"] == "openai"));
    assert!(reports[0]["failed"][0]["reason"].as_str().unwrap().contains("503"));
    assert_no_keys(&events);

    // Streaming llm node: the answer streams from Azure.
    let llm = json!({"id": "llm", "type": "llm", "model": model(&deployment),
        "prompt_template": [{"role": "user", "text": "{{#sys.query#}}"}]});
    let events = run(llm, models, "Count from 1 to 5, separated by commas.").await;
    let answer = text(&events).unwrap();
    println!("llm answer (via Azure): {answer}, {} chunks", chunks(&events));
    assert!(answer.contains('5'), "{answer}");
    assert!(chunks(&events) > 1, "streamed");
    assert_eq!(failovers(&events)[0]["provider"], "azure-openai");
    assert_no_keys(&events);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs OPENAI_API_KEY and Azure OpenAI credentials"]
async fn live_healthy_openai_answers_itself() {
    let (Some(deployment), Some(models)) = (deployment(), models(None, None)) else {
        panic!("set OPENAI_API_KEY and Azure OpenAI credentials");
    };
    let llm = json!({"id": "llm", "type": "llm", "model": model(&deployment),
        "prompt_template": [{"role": "user", "text": "{{#sys.query#}}"}]});
    let events = run(llm, models, "Say OK.").await;
    println!("openai answer: {:?}", text(&events));
    text(&events).unwrap();
    assert!(failovers(&events).is_empty(), "no failover when OpenAI answers");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs Azure OpenAI credentials"]
async fn live_wrong_openai_key_is_an_error_not_a_failover() {
    let invalid = "sk-invalid-graphrt-failover-test".to_owned();
    let (Some(deployment), Some(models)) = (deployment(), models(None, Some(invalid))) else {
        panic!("set Azure OpenAI credentials and AZURE_OPENAI_CHAT_DEPLOYMENT");
    };
    let llm = json!({"id": "llm", "type": "llm", "model": model(&deployment),
        "prompt_template": [{"role": "user", "text": "{{#sys.query#}}"}]});
    let events = run(llm, models, "Say OK.").await;
    let error = text(&events).unwrap_err();
    println!("wrong key: {error}");
    assert!(error.contains("authentication failed") && error.contains("openai/"), "{error}");
    assert!(failovers(&events).is_empty());
    assert_no_keys(&events);
}
