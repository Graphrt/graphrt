//! Live failover from OpenAI to Gemini (opt-in, real keys, small cost).
//!
//! ```sh
//! OPENAI_API_KEY=... GEMINI_API_KEY=... [GRAPHRT_LIVE_GEMINI_MODEL=gemini-3.8-flash] \
//!   cargo test -p graphrt-llm --all-features --test live_failover_gemini -- --ignored --nocapture
//! ```
//!
//! - Whole outage: every OpenAI call answers 503 (a local server), an agent with a tool runs on
//!   Gemini from its first turn.
//! - Partial outage: a local proxy passes the first OpenAI call to OpenAI (a tool call) and
//!   answers 503 afterwards, so the agent's next turn goes to Gemini with OpenAI's tool call in
//!   its history (no Gemini thought signature on it).

#![cfg(all(feature = "openai", feature = "gemini", feature = "mock"))]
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
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn var(name: &str) -> String {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| panic!("set {name}"))
}

fn gemini_model() -> String {
    std::env::var("GRAPHRT_LIVE_GEMINI_MODEL").unwrap_or_else(|_| "gemini-3.8-flash".into())
}

/// A local OpenAI stand-in: the first `pass` requests go to OpenAI, the rest answer 503.
async fn flaky_openai(pass: usize) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(AtomicUsize::new(0));
    let counter = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let n = counter.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 65536];
                let header_end = loop {
                    let read = socket.read(&mut tmp).await.unwrap_or(0);
                    if read == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..read]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let len: usize = head
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().to_owned()))
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                while buf.len() < header_end + len {
                    let read = socket.read(&mut tmp).await.unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..read]);
                }
                let (status, content_type, body) = if n < pass {
                    let response = reqwest::Client::new()
                        .post("https://api.openai.com/v1/chat/completions")
                        .bearer_auth(var("OPENAI_API_KEY"))
                        .header("content-type", "application/json")
                        .body(buf[header_end..].to_vec())
                        .send()
                        .await
                        .unwrap();
                    let status = response.status().as_u16();
                    let content_type = response
                        .headers()
                        .get("content-type")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("application/json")
                        .to_owned();
                    (status, content_type, response.bytes().await.unwrap().to_vec())
                } else {
                    (503, "application/json".to_owned(), br#"{"error":{"message":"simulated outage"}}"#.to_vec())
                };
                let head = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (format!("http://{addr}/v1"), seen)
}

fn models(openai_base: &str) -> ModelRegistry {
    ModelRegistry::from_vars(&[
        ("OPENAI_API_KEY".to_owned(), var("OPENAI_API_KEY")),
        ("OPENAI_BASE_URL".to_owned(), openai_base.to_owned()),
        ("GEMINI_API_KEY".to_owned(), var("GEMINI_API_KEY")),
    ])
    .unwrap()
}

/// The tool's name: Desktop names helper agents by their id, which may start with a digit.
fn tool_name() -> String {
    std::env::var("GRAPHRT_LIVE_TOOL_NAME").unwrap_or_else(|_| "order_status".into())
}

fn tools() -> ToolRegistry {
    let spec = ToolSpec {
        name: tool_name(),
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

fn agent_graph() -> Arc<Graph> {
    let doc = json!({"graph": {
        "nodes": [
            {"id": "start", "type": "start"},
            {"id": "agent", "type": "agent", "query": "{{#sys.query#}}", "tools": [format!("shop/{}", tool_name())],
             "instruction": "Answer in one short sentence. Always use the tool for order questions.",
             "model": {"provider": "openai", "name": "gpt-4o-mini", "completion_params": {"temperature": 0},
                       "fallbacks": [{"provider": "gemini", "name": gemini_model()}]}},
            {"id": "end", "type": "end", "outputs": [{"variable": "text", "value_selector": ["agent", "text"]}]}
        ],
        "edges": [{"source": "start", "target": "agent"}, {"source": "agent", "target": "end"}]
    }});
    let mut registry = Registry::with_builtins();
    graphrt_llm::register(&mut registry);
    Arc::new(Graph::build(Workflow::from_value(doc).unwrap(), &registry).unwrap())
}

async fn run(models: ModelRegistry) -> (Result<String, String>, Vec<Json>, Vec<String>) {
    let engine = Engine::new(agent_graph()).with_services(Services::new().with(models).with(tools()));
    let events: Vec<Event> = engine.run(RunInput::new().sys("query", "When did order A-17 ship?")).collect().await;
    let failovers = events
        .iter()
        .filter_map(|e| match e {
            Event::NodeProgress { name, data, .. } if name == "model_failover" => Some(data.to_json()),
            _ => None,
        })
        .collect();
    let tools_called = events
        .iter()
        .filter_map(|e| match e {
            Event::NodeProgress { name, data, .. } if name.starts_with("tool") => {
                Some(format!("{name}: {}", data.to_json()))
            }
            _ => None,
        })
        .collect();
    let text = match events.last() {
        Some(Event::RunSucceeded { outputs, .. }) => Ok(outputs["text"].to_text()),
        Some(Event::RunFailed { error, .. }) => Err(error.clone()),
        other => Err(format!("{other:?}")),
    };
    let dump = format!("{events:?}");
    for key in [var("OPENAI_API_KEY"), var("GEMINI_API_KEY")] {
        assert!(!dump.contains(&key), "a key is in the events");
    }
    (text, failovers, tools_called)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs OPENAI_API_KEY and GEMINI_API_KEY"]
async fn live_openai_outage_runs_the_agent_on_gemini() {
    let (base, seen) = flaky_openai(0).await;
    let (text, failovers, tools) = run(models(&base)).await;
    println!("whole outage -> {}: {text:?}\n  tools: {tools:?}\n  failovers: {failovers:?}", gemini_model());
    let text = text.unwrap();
    assert!(text.contains("12") || text.to_lowercase().contains("march"), "{text}");
    assert!(!failovers.is_empty() && failovers.iter().all(|f| f["provider"] == "gemini"));
    assert!(seen.load(Ordering::SeqCst) >= 2);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs OPENAI_API_KEY and GEMINI_API_KEY"]
async fn live_gemini_calls_a_tool_whose_name_starts_with_a_digit() {
    if std::env::var("GRAPHRT_LIVE_TOOL_NAME").is_err() {
        panic!("run with GRAPHRT_LIVE_TOOL_NAME=3f2a9c1e-77aa-4b1e-9d1f-0c3b2a1d4e5f");
    }
    let (base, _) = flaky_openai(0).await;
    let (text, failovers, tools) = run(models(&base)).await;
    println!("tool `{}` on {}: {text:?}\n  tools: {tools:?}", tool_name(), gemini_model());
    let text = text.unwrap();
    assert!(text.contains("12") || text.to_lowercase().contains("march"), "{text}");
    assert!(!tools.is_empty() && failovers.iter().all(|f| f["provider"] == "gemini"));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs OPENAI_API_KEY and GEMINI_API_KEY"]
async fn live_partial_outage_switches_to_gemini_after_openais_tool_call() {
    let (base, seen) = flaky_openai(1).await;
    let (text, failovers, tools) = run(models(&base)).await;
    println!(
        "OpenAI turn 1, then {}: {text:?}\n  tools: {tools:?}\n  failovers: {failovers:?}\n  openai calls: {}",
        gemini_model(),
        seen.load(Ordering::SeqCst)
    );
    let text = text.unwrap();
    assert!(text.contains("12") || text.to_lowercase().contains("march"), "{text}");
    assert_eq!(failovers.len(), 1, "only the answer turn failed over");
    assert_eq!(failovers[0]["provider"], "gemini");
}
