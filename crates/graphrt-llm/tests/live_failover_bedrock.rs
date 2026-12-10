//! Live failover from OpenAI to Claude on AWS Bedrock (opt-in, real keys, small cost).
//!
//! ```sh
//! OPENAI_API_KEY=... AWS_ACCESS_KEY_ID=... AWS_SECRET_ACCESS_KEY=... [AWS_SESSION_TOKEN=...] \
//! [AWS_REGION=us-east-1] [GRAPHRT_LIVE_BEDROCK_MODEL=us.anthropic.claude-haiku-4-5-20251001-v1:0] \
//!   cargo test -p graphrt-llm --all-features --test live_failover_bedrock -- --ignored --nocapture --test-threads 1
//! ```
//!
//! (`AWS_BEARER_TOKEN_BEDROCK` works instead of the access keys.)
//!
//! - Whole outage: every OpenAI call answers 503 (a local server), an agent with a tool runs on
//!   Claude from its first turn (Bedrock `toolUse` / `toolResult`).
//! - Partial outage: a local proxy passes the first OpenAI call to OpenAI (a tool call) and
//!   answers 503 afterwards, so Claude answers with OpenAI's tool call (its `call_...` id) in
//!   its history.
//! - Structured output: an `llm` node with a JSON schema gets its object from Claude.
//! - Cost: the run is charged at Claude's price, not OpenAI's.
//! - OpenAI-only parameters: an `llm` node with `presence_penalty`, `frequency_penalty` and
//!   `logit_bias` still gets its answer from Claude (they are not sent to it), with the common
//!   parameters applied.
//! - `temperature` with `top_p`: Claude 4.1 and later refuse both in one request, so they get
//!   the temperature only, as the primary model and as a fallback (Haiku 4.5; Sonnet 4.6 too
//!   when `GRAPHRT_LIVE_BEDROCK_SONNET=us.anthropic.claude-sonnet-4-6` asks for it).

#![cfg(all(feature = "openai", feature = "bedrock", feature = "mock"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing, clippy::print_stdout)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures::StreamExt;
use futures::future::BoxFuture;
use graphrt_core::Value;
use graphrt_core::Workflow;
use graphrt_core::engine::{Engine, RunInput};
use graphrt_core::event::Event;
use graphrt_core::graph::Graph;
use graphrt_core::node::{Node, NodeContext, NodeOutput, NodeResult, Registry, Services};
use graphrt_core::tool::{ToolOutput, ToolRegistry, ToolSpec};
use graphrt_core::tool_node::NativeTools;
use graphrt_llm::ModelRegistry;
use graphrt_llm::registry::Price;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

fn required(name: &str) -> String {
    var(name).unwrap_or_else(|| panic!("set {name}"))
}

fn claude() -> String {
    var("GRAPHRT_LIVE_BEDROCK_MODEL").unwrap_or_else(|| "us.anthropic.claude-haiku-4-5-20251001-v1:0".into())
}

/// Claude Haiku 4.5 list price on Bedrock (USD per million input and output tokens).
const CLAUDE_PRICE: (f64, f64) = (1.0, 5.0);

/// The credential values the test read, none of which may reach an event.
fn secrets() -> Vec<String> {
    ["OPENAI_API_KEY", "AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY", "AWS_SESSION_TOKEN", "AWS_BEARER_TOKEN_BEDROCK"]
        .iter()
        .filter_map(|name| var(name))
        .collect()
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
                        .bearer_auth(required("OPENAI_API_KEY"))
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

/// `openai` pointed at `openai_base` and `bedrock` from the AWS variables, both priced.
fn models(openai_base: &str) -> ModelRegistry {
    let mut vars = vec![
        ("OPENAI_API_KEY".to_owned(), required("OPENAI_API_KEY")),
        ("OPENAI_BASE_URL".to_owned(), openai_base.to_owned()),
        ("AWS_REGION".to_owned(), var("AWS_REGION").unwrap_or_else(|| "us-east-1".into())),
    ];
    for name in ["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY", "AWS_SESSION_TOKEN", "AWS_BEARER_TOKEN_BEDROCK"] {
        if let Some(value) = var(name) {
            vars.push((name.to_owned(), value));
        }
    }
    let mut registry = ModelRegistry::from_vars(&vars).unwrap();
    registry.get("bedrock").unwrap_or_else(|_| panic!("set AWS_ACCESS_KEY_ID + AWS_SECRET_ACCESS_KEY"));
    registry.set_price("openai", "gpt-4o-mini", Price::new(0.15, 0.60).unwrap());
    registry.set_price("bedrock", claude(), Price::new(CLAUDE_PRICE.0, CLAUDE_PRICE.1).unwrap());
    registry
}

fn model() -> Json {
    json!({"provider": "openai", "name": "gpt-4o-mini", "completion_params": {"temperature": 0},
           "fallbacks": [{"provider": "bedrock", "name": claude()}]})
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

fn graph(node: Json, output: &str) -> Arc<Graph> {
    let id = node["id"].as_str().unwrap().to_owned();
    let doc = json!({"graph": {
        "nodes": [
            {"id": "start", "type": "start"},
            node,
            {"id": "end", "type": "end", "outputs": [{"variable": "out", "value_selector": [id, output]}]}
        ],
        "edges": [{"source": "start", "target": id}, {"source": id, "target": "end"}]
    }});
    let mut registry = Registry::with_builtins();
    graphrt_llm::register(&mut registry);
    Arc::new(Graph::build(Workflow::from_value(doc).unwrap(), &registry).unwrap())
}

fn agent() -> Json {
    json!({"id": "agent", "type": "agent", "query": "{{#sys.query#}}", "tools": ["shop/order_status"],
           "instruction": "Answer in one short sentence. Always use the tool for order questions.",
           "model": model()})
}

struct Outcome {
    out: Result<Json, String>,
    failovers: Vec<Json>,
    tools: Vec<String>,
    /// The `warnings` of the steps, as one string.
    warnings: String,
}

async fn run(graph: Arc<Graph>, models: ModelRegistry, input: RunInput) -> Outcome {
    let engine = Engine::new(graph).with_services(Services::new().with(models).with(tools()));
    let events: Vec<Event> = engine.run(input).collect().await;
    let dump = format!("{events:?}");
    for secret in secrets() {
        assert!(!dump.contains(&secret), "a credential is in the events");
    }
    let failovers = events
        .iter()
        .filter_map(|e| match e {
            Event::NodeProgress { name, data, .. } if name == "model_failover" => Some(data.to_json()),
            _ => None,
        })
        .collect();
    let tools = events
        .iter()
        .filter_map(|e| match e {
            Event::NodeProgress { name, data, .. } if name.starts_with("tool") => {
                Some(format!("{name}: {}", data.to_json()))
            }
            _ => None,
        })
        .collect();
    let warnings = events
        .iter()
        .filter_map(|e| match e {
            Event::NodeSucceeded { metadata, .. } => metadata.get("warnings").map(|w| w.to_json().to_string()),
            _ => None,
        })
        .collect();
    let out = match events.last() {
        Some(Event::RunSucceeded { outputs, .. }) => Ok(outputs["out"].to_json()),
        Some(Event::RunFailed { error, .. }) => Err(error.clone()),
        other => Err(format!("{other:?}")),
    };
    Outcome { out, failovers, tools, warnings }
}

fn says_12_march(text: &str) -> bool {
    text.contains("12") || text.to_lowercase().contains("march")
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs OPENAI_API_KEY and AWS Bedrock credentials"]
async fn live_openai_outage_runs_the_agent_on_claude_with_its_tool() {
    let (base, seen) = flaky_openai(0).await;
    let outcome =
        run(graph(agent(), "text"), models(&base), RunInput::new().sys("query", "When did order A-17 ship?")).await;
    println!(
        "whole outage -> {}: {:?}\n  tools: {:?}\n  failovers: {:?}",
        claude(),
        outcome.out,
        outcome.tools,
        outcome.failovers
    );
    let text = outcome.out.unwrap();
    assert!(says_12_march(text.as_str().unwrap()), "{text}");
    assert!(outcome.tools.iter().any(|t| t.contains("order_status")), "Claude called the tool");
    assert!(outcome.failovers.len() >= 2, "the tool turn and the answer turn");
    for report in &outcome.failovers {
        assert_eq!(report["provider"], "bedrock");
        assert_eq!(report["model"], claude().as_str());
        assert!(report["failed"][0]["reason"].as_str().unwrap().contains("503"), "{report}");
    }
    assert!(seen.load(Ordering::SeqCst) >= 2);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs OPENAI_API_KEY and AWS Bedrock credentials"]
async fn live_partial_outage_switches_to_claude_after_openais_tool_call() {
    let (base, seen) = flaky_openai(1).await;
    let outcome =
        run(graph(agent(), "text"), models(&base), RunInput::new().sys("query", "When did order A-17 ship?")).await;
    println!(
        "OpenAI turn 1, then {}: {:?}\n  tools: {:?}\n  failovers: {:?}\n  openai calls: {}",
        claude(),
        outcome.out,
        outcome.tools,
        outcome.failovers,
        seen.load(Ordering::SeqCst)
    );
    let text = outcome.out.unwrap();
    assert!(says_12_march(text.as_str().unwrap()), "{text}");
    assert!(!outcome.tools.is_empty(), "OpenAI called the tool");
    assert_eq!(outcome.failovers.len(), 1, "only the answer turn failed over");
    assert_eq!(outcome.failovers[0]["provider"], "bedrock");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs OPENAI_API_KEY and AWS Bedrock credentials"]
async fn live_structured_output_comes_from_claude() {
    let (base, _) = flaky_openai(0).await;
    let llm = json!({"id": "llm", "type": "llm", "model": model(),
        "prompt_template": [{"role": "user", "text": "{{#sys.query#}}"}],
        "structured_output": {"schema": {"type": "object",
            "properties": {"order": {"type": "string"}, "shipped_day": {"type": "integer"}, "shipped_month": {"type": "string"}},
            "required": ["order", "shipped_day", "shipped_month"], "additionalProperties": false}}});
    let query = "Order A-17 shipped on 12 March. Give the order number, the day and the month.";
    let outcome = run(graph(llm, "structured_output"), models(&base), RunInput::new().sys("query", query)).await;
    println!("structured output via {}: {:?}\n  failovers: {:?}", claude(), outcome.out, outcome.failovers);
    let object = outcome.out.unwrap();
    assert_eq!(object["order"], "A-17", "{object}");
    assert_eq!(object["shipped_day"], 12, "{object}");
    assert!(object["shipped_month"].as_str().unwrap().to_lowercase().starts_with("mar"), "{object}");
    assert_eq!(outcome.failovers.len(), 1);
    assert_eq!(outcome.failovers[0]["provider"], "bedrock");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs OPENAI_API_KEY and AWS Bedrock credentials"]
async fn live_openai_only_parameters_do_not_stop_the_failover_to_claude() {
    let (base, _) = flaky_openai(0).await;
    let model = json!({"provider": "openai", "name": "gpt-4o-mini",
        "completion_params": {"temperature": 0, "top_p": 0.9, "max_tokens": 40, "stop": ["ZZZ"],
                              "presence_penalty": 0.5, "frequency_penalty": 0.3, "logit_bias": {"50256": -100}},
        "fallbacks": [{"provider": "bedrock", "name": claude()}]});
    let llm = json!({"id": "llm", "type": "llm", "model": model,
        "prompt_template": [{"role": "user", "text": "{{#sys.query#}}"}]});
    let query = "Reply with the single word: pong";
    let outcome = run(graph(llm, "text"), models(&base), RunInput::new().sys("query", query)).await;
    println!(
        "OpenAI-only parameters via {}: {:?}\n  failovers: {:?}\n  warnings: {}",
        claude(),
        outcome.out,
        outcome.failovers,
        outcome.warnings
    );
    let text = outcome.out.unwrap();
    assert!(text.as_str().unwrap().to_lowercase().contains("pong"), "{text}");
    assert_eq!(outcome.failovers.len(), 1);
    assert_eq!(outcome.failovers[0]["provider"], "bedrock");
    for key in ["presence_penalty", "frequency_penalty", "logit_bias", "top_p"] {
        assert!(outcome.warnings.contains(&format!("`{key}`")), "{}", outcome.warnings);
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs OPENAI_API_KEY and AWS Bedrock credentials"]
async fn live_claude_as_the_primary_takes_temperature_and_top_p_set_together() {
    // Claude Sonnet costs several times Claude Haiku: it runs only when it is asked for by name.
    let models_under_test = std::iter::once(claude()).chain(var("GRAPHRT_LIVE_BEDROCK_SONNET"));
    for model in models_under_test {
        let llm = json!({"id": "llm", "type": "llm",
            "model": {"provider": "bedrock", "name": model,
                      "completion_params": {"temperature": 0.2, "top_p": 0.9, "max_tokens": 20}},
            "prompt_template": [{"role": "user", "text": "{{#sys.query#}}"}]});
        let outcome =
            run(graph(llm, "text"), models("http://127.0.0.1:9/v1"), RunInput::new().sys("query", "Reply with: pong"))
                .await;
        println!("temperature + top_p on {model}: {:?}\n  warnings: {}", outcome.out, outcome.warnings);
        let text = outcome.out.unwrap();
        assert!(text.as_str().unwrap().to_lowercase().contains("pong"), "{text}");
        assert!(outcome.warnings.contains("`top_p`"), "{}", outcome.warnings);
    }
}

/// A node that outputs what the run spent of its cost budget so far (`spent`, micro units).
#[derive(Debug)]
struct SpentProbe;

const PROBE_BUDGET: u64 = 1_000_000;

impl Node for SpentProbe {
    fn run(&self, ctx: NodeContext) -> BoxFuture<'_, NodeResult> {
        Box::pin(async move {
            let left = ctx.budget().and_then(|budget| budget.remaining_cost_micros()).unwrap_or(PROBE_BUDGET);
            #[allow(clippy::cast_possible_wrap)]
            let spent = (PROBE_BUDGET - left) as i64;
            Ok(NodeOutput::new().with("spent", Value::from(spent)).into())
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs OPENAI_API_KEY and AWS Bedrock credentials"]
async fn live_failed_over_call_is_charged_at_claudes_price() {
    let (base, _) = flaky_openai(0).await;
    let doc = json!({"graph": {
        "nodes": [
            {"id": "start", "type": "start"},
            {"id": "llm", "type": "llm", "model": model(),
             "prompt_template": [{"role": "user", "text": "{{#sys.query#}}"}]},
            {"id": "probe", "type": "spent-probe"},
            {"id": "end", "type": "end", "outputs": [{"variable": "out", "value_selector": ["probe", "spent"]}]}
        ],
        "edges": [{"source": "start", "target": "llm"}, {"source": "llm", "target": "probe"}, {"source": "probe", "target": "end"}]
    }});
    let mut registry = Registry::with_builtins();
    graphrt_llm::register(&mut registry);
    registry.register("spent-probe", |_doc| Ok(Arc::new(SpentProbe)));
    let graph = Arc::new(Graph::build(Workflow::from_value(doc).unwrap(), &registry).unwrap());
    let engine = Engine::new(graph).with_services(Services::new().with(models(&base)));
    let mut input = RunInput::new().sys("query", "Count from 1 to 30, separated by commas.");
    input.max_cost_micros = Some(PROBE_BUDGET);
    let events: Vec<Event> = engine.run(input).collect().await;
    let usage = events
        .iter()
        .find_map(|e| match e {
            Event::NodeSucceeded { node_id, usage: Some(usage), .. } if &**node_id == "llm" => Some(*usage),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the llm step did not succeed: {events:?}"));
    let spent = match events.last() {
        Some(Event::RunSucceeded { outputs, .. }) => outputs["out"].to_json().as_u64().unwrap(),
        other => panic!("{other:?}"),
    };
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let at = |(input, output): (f64, f64)| {
        (usage.prompt_tokens as f64 * input + usage.completion_tokens as f64 * output).round() as u64
    };
    let (claude_cost, openai_cost) = (at(CLAUDE_PRICE), at((0.15, 0.60)));
    println!(
        "cost via {}: {spent} micro units for {usage:?} (Claude price {claude_cost}, gpt-4o-mini {openai_cost})",
        claude()
    );
    assert!(spent.abs_diff(claude_cost) <= 1, "charged {spent}, Claude's price makes {claude_cost}");
    assert!(spent > openai_cost);
}
