//! Provider-specific `completion_params` on a failover, against fake provider
//! servers: the primary (OpenAI) answers 503 and the call fails over to Bedrock,
//! Gemini or Azure OpenAI, configured through a providers file.
//!
//! - A fallback of another API gets only the parameters it has an equivalent
//!   for: OpenAI's `presence_penalty`, `frequency_penalty` and `logit_bias` never
//!   reach Bedrock (`additionalModelRequestFields`) or Gemini (`generationConfig`),
//!   `seed` reaches Gemini, and the node says in its warnings which parameters
//!   were not sent, naming them without their values.
//! - The common parameters (`temperature`, `top_p`, `max_tokens`, `stop`) reach
//!   every fallback under its own names.
//! - A fallback of the same API (Azure OpenAI) and the primary get every parameter.
//! - Claude 4.1 and later (Anthropic API and Bedrock) take `temperature` or `top_p`,
//!   not both: with both set they get the temperature and a warning names `top_p`,
//!   as the primary model and as a fallback. Earlier Claude models get both.
//! - No key is ever in an event.

#![cfg(all(feature = "openai", feature = "anthropic", feature = "gemini", feature = "bedrock", feature = "mock"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::{Arc, Mutex};

use futures::StreamExt;
use graphrt_core::Workflow;
use graphrt_core::engine::{Engine, RunInput};
use graphrt_core::event::Event;
use graphrt_core::graph::Graph;
use graphrt_core::node::{Registry, Services};
use graphrt_llm::ModelRegistry;
use graphrt_llm::providers::ProvidersConfig;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const OPENAI_KEY: &str = "sk-openai-test-0123456789";
const AZURE_KEY: &str = "azure-test-key-0123456789";
const GEMINI_KEY: &str = "AIza-gemini-test-0123456789";
const BEDROCK_KEY: &str = "bedrock-api-key-test-0123456789";
const ANTHROPIC_KEY: &str = "sk-ant-test-0123456789";
const CLAUDE: &str = "us.anthropic.claude-haiku-4-5-20251001-v1:0";

/// Serves `reply` (status, content type, body) to every request. Returns the
/// base URL and the request bodies seen.
async fn serve(status: u16, content_type: &'static str, body: Vec<u8>) -> (String, Arc<Mutex<Vec<Json>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let seen = seen2.clone();
            let body = body.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                let header_end = loop {
                    let n = socket.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
                let len: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(0);
                while buf.len() < header_end + len {
                    let n = socket.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                seen.lock().unwrap().push(serde_json::from_slice(&buf[header_end..]).unwrap_or(Json::Null));
                let mut out = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                )
                .into_bytes();
                out.extend_from_slice(&body);
                let _ = socket.write_all(&out).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (format!("http://{addr}"), seen)
}

async fn unavailable() -> (String, Arc<Mutex<Vec<Json>>>) {
    serve(503, "application/json", br#"{"error":{"message":"The server is overloaded"}}"#.to_vec()).await
}

fn openai_stream(text: &str) -> Vec<u8> {
    let delta = json!({"choices": [{"index": 0, "delta": {"content": text}}]});
    format!(
        "data: {delta}\n\n\
         data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
         data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":10,\"completion_tokens\":2,\"total_tokens\":12}}}}\n\n\
         data: [DONE]\n\n"
    )
    .into_bytes()
}

fn gemini_stream(text: &str) -> Vec<u8> {
    let chunk = json!({"candidates": [{"content": {"role": "model", "parts": [{"text": text}]}, "finishReason": "STOP"}],
                       "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 2, "totalTokenCount": 12}});
    format!("data: {chunk}\r\n\r\n").into_bytes()
}

fn anthropic_stream(text: &str) -> Vec<u8> {
    let delta = json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}});
    [
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n".to_owned(),
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n".to_owned(),
        format!("event: content_block_delta\ndata: {delta}\n\n"),
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n".to_owned(),
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n".to_owned(),
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_owned(),
    ]
    .concat()
    .into_bytes()
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { 0xEDB8_8320 ^ (crc >> 1) } else { crc >> 1 };
        }
    }
    !crc
}

/// One AWS event-stream message.
fn frame(event_type: &str, payload: &Json) -> Vec<u8> {
    let payload = payload.to_string().into_bytes();
    let mut headers = Vec::new();
    for (name, value) in
        [(":event-type", event_type), (":content-type", "application/json"), (":message-type", "event")]
    {
        headers.push(u8::try_from(name.len()).unwrap());
        headers.extend_from_slice(name.as_bytes());
        headers.push(7);
        headers.extend_from_slice(&u16::try_from(value.len()).unwrap().to_be_bytes());
        headers.extend_from_slice(value.as_bytes());
    }
    let total = u32::try_from(12 + headers.len() + payload.len() + 4).unwrap();
    let mut out = Vec::new();
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(&u32::try_from(headers.len()).unwrap().to_be_bytes());
    let prelude_crc = crc32(&out);
    out.extend_from_slice(&prelude_crc.to_be_bytes());
    out.extend_from_slice(&headers);
    out.extend_from_slice(&payload);
    let crc = crc32(&out);
    out.extend_from_slice(&crc.to_be_bytes());
    out
}

fn bedrock_stream(text: &str) -> Vec<u8> {
    [
        ("messageStart", json!({"role": "assistant"})),
        ("contentBlockDelta", json!({"contentBlockIndex": 0, "delta": {"text": text}})),
        ("contentBlockStop", json!({"contentBlockIndex": 0})),
        ("messageStop", json!({"stopReason": "end_turn"})),
        ("metadata", json!({"usage": {"inputTokens": 10, "outputTokens": 2, "totalTokens": 12}})),
    ]
    .iter()
    .flat_map(|(kind, payload)| frame(kind, payload))
    .collect()
}

/// Every provider through a providers file, so the configured wrappers are in
/// the path too.
fn registry(openai: &str, azure: &str, gemini: &str, bedrock: &str) -> ModelRegistry {
    registry_with_anthropic(openai, azure, gemini, bedrock, "http://127.0.0.1:9")
}

fn registry_with_anthropic(openai: &str, azure: &str, gemini: &str, bedrock: &str, anthropic: &str) -> ModelRegistry {
    let config = ProvidersConfig::from_value(json!({"providers": [
        {"name": "openai", "kind": "openai", "base_url": format!("{openai}/v1"), "api_key_env": "OPENAI_API_KEY"},
        {"name": "azure-openai", "kind": "openai", "base_url": format!("{azure}/openai/v1"),
         "api_key_env": "AZURE_OPENAI_API_KEY", "auth_header": "api-key"},
        {"name": "gemini", "kind": "gemini", "base_url": gemini, "api_key_env": "GEMINI_API_KEY"},
        {"name": "bedrock", "kind": "bedrock", "region": "us-east-1", "base_url": bedrock,
         "api_key_env": "AWS_BEARER_TOKEN_BEDROCK"},
        {"name": "anthropic", "kind": "anthropic", "base_url": anthropic, "api_key_env": "ANTHROPIC_API_KEY"}
    ]}))
    .unwrap();
    let vars: Vec<(String, String)> = [
        ("OPENAI_API_KEY", OPENAI_KEY),
        ("AZURE_OPENAI_API_KEY", AZURE_KEY),
        ("GEMINI_API_KEY", GEMINI_KEY),
        ("AWS_BEARER_TOKEN_BEDROCK", BEDROCK_KEY),
        ("ANTHROPIC_API_KEY", ANTHROPIC_KEY),
    ]
    .iter()
    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
    .collect();
    ModelRegistry::from_config_with_vars(&config, &vars).unwrap()
}

/// OpenAI-only parameters next to the common ones.
fn completion_params() -> Json {
    json!({
        "temperature": 0.3,
        "top_p": 0.9,
        "max_tokens": 64,
        "stop": ["END"],
        "presence_penalty": 0.6,
        "frequency_penalty": 0.4,
        "logit_bias": {"50256": -100},
        "seed": 42
    })
}

fn graph(fallback: Json) -> Arc<Graph> {
    graph_of(json!({"provider": "openai", "name": "gpt-4o-mini", "completion_params": completion_params(),
                    "fallbacks": [fallback]}))
}

fn graph_of(model: Json) -> Arc<Graph> {
    let doc = json!({"graph": {
        "nodes": [
            {"id": "start", "type": "start"},
            {"id": "llm", "type": "llm", "model": model,
             "prompt_template": [{"role": "user", "text": "{{#sys.query#}}"}]},
            {"id": "end", "type": "end", "outputs": [{"variable": "text", "value_selector": ["llm", "text"]}]}
        ],
        "edges": [{"source": "start", "target": "llm"}, {"source": "llm", "target": "end"}]
    }});
    let mut registry = Registry::with_builtins();
    graphrt_llm::register(&mut registry);
    Arc::new(Graph::build(Workflow::from_value(doc).unwrap(), &registry).unwrap())
}

async fn run(fallback: Json, models: ModelRegistry) -> Vec<Event> {
    run_graph(graph(fallback), models).await
}

async fn run_graph(graph: Arc<Graph>, models: ModelRegistry) -> Vec<Event> {
    let engine = Engine::new(graph).with_services(Services::new().with(models));
    engine.run(RunInput::new().sys("query", "hello")).collect().await
}

fn text(events: &[Event]) -> String {
    match events.last() {
        Some(Event::RunSucceeded { outputs, .. }) => outputs["text"].to_text(),
        other => panic!("expected success, got {other:?}"),
    }
}

/// The `warnings` of the llm step, as one string.
fn warnings(events: &[Event]) -> String {
    events
        .iter()
        .find_map(|e| match e {
            Event::NodeSucceeded { node_id, metadata, .. } if &**node_id == "llm" => {
                Some(metadata.get("warnings").map(|w| w.to_json().to_string()).unwrap_or_default())
            }
            _ => None,
        })
        .unwrap_or_default()
}

fn assert_no_keys(events: &[Event]) {
    let text = format!("{events:?}");
    for key in [OPENAI_KEY, AZURE_KEY, GEMINI_KEY, BEDROCK_KEY, ANTHROPIC_KEY] {
        assert!(!text.contains(key), "a key is in the events");
    }
}

/// The primary got every parameter, as before.
fn assert_primary_got_everything(seen: &Arc<Mutex<Vec<Json>>>) {
    let body = seen.lock().unwrap()[0].clone();
    assert_eq!(body["presence_penalty"], 0.6);
    assert_eq!(body["frequency_penalty"], 0.4);
    assert_eq!(body["logit_bias"]["50256"], -100);
    assert_eq!(body["seed"], 42);
    assert_eq!(body["temperature"], 0.3);
    assert_eq!(body["top_p"], 0.9);
}

#[tokio::test(flavor = "multi_thread")]
async fn openai_to_bedrock_sends_claude_no_openai_only_parameters() {
    let (openai, openai_seen) = unavailable().await;
    let (bedrock, bedrock_seen) = serve(200, "application/vnd.amazon.eventstream", bedrock_stream("from claude")).await;
    let models = registry(&openai, "http://127.0.0.1:9", "http://127.0.0.1:9", &bedrock);
    let events = run(json!({"provider": "bedrock", "name": CLAUDE}), models).await;
    assert_eq!(text(&events), "from claude");
    assert_primary_got_everything(&openai_seen);

    let body = bedrock_seen.lock().unwrap()[0].clone();
    assert!(body.get("additionalModelRequestFields").is_none(), "{body}");
    assert!(!body.to_string().contains("penalty") && !body.to_string().contains("logit_bias"), "{body}");
    let inference = &body["inferenceConfig"];
    assert_eq!(inference["temperature"], 0.3);
    assert!(inference.get("topP").is_none(), "Claude Haiku 4.5 takes temperature or top_p: {body}");
    assert_eq!(inference["maxTokens"], 64);
    assert_eq!(inference["stopSequences"], json!(["END"]));

    let warnings = warnings(&events);
    for key in ["presence_penalty", "frequency_penalty", "logit_bias", "seed", "top_p"] {
        assert!(warnings.contains(&format!("`{key}`")), "{warnings}");
    }
    assert!(warnings.contains(&format!("bedrock/{CLAUDE}")), "{warnings}");
    assert!(!warnings.contains("-100") && !warnings.contains("0.6"), "values are never named: {warnings}");
    assert_no_keys(&events);
}

#[tokio::test(flavor = "multi_thread")]
async fn openai_to_gemini_keeps_the_seed_and_drops_the_penalties() {
    let (openai, openai_seen) = unavailable().await;
    let (gemini, gemini_seen) = serve(200, "text/event-stream", gemini_stream("from gemini")).await;
    let models = registry(&openai, "http://127.0.0.1:9", &gemini, "http://127.0.0.1:9");
    let events = run(json!({"provider": "gemini", "name": "gemini-2.5-flash"}), models).await;
    assert_eq!(text(&events), "from gemini");
    assert_primary_got_everything(&openai_seen);

    let body = gemini_seen.lock().unwrap()[0].clone();
    let config = body["generationConfig"].as_object().unwrap().clone();
    let mut keys: Vec<&str> = config.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["maxOutputTokens", "seed", "stopSequences", "temperature", "topP"], "{body}");
    assert_eq!(config["seed"], 42);
    assert_eq!(config["temperature"], 0.3);
    assert_eq!(config["topP"], 0.9);
    assert_eq!(config["maxOutputTokens"], 64);
    assert_eq!(config["stopSequences"], json!(["END"]));

    let warnings = warnings(&events);
    for key in ["presence_penalty", "frequency_penalty", "logit_bias"] {
        assert!(warnings.contains(&format!("`{key}`")), "{warnings}");
    }
    assert!(!warnings.contains("`seed`"), "{warnings}");
    assert_no_keys(&events);
}

#[tokio::test(flavor = "multi_thread")]
async fn openai_to_azure_keeps_every_parameter() {
    let (openai, openai_seen) = unavailable().await;
    let (azure, azure_seen) = serve(200, "text/event-stream", openai_stream("from azure")).await;
    let models = registry(&openai, &azure, "http://127.0.0.1:9", "http://127.0.0.1:9");
    let events = run(json!({"provider": "azure-openai", "name": "gpt-4o-mini-prod"}), models).await;
    assert_eq!(text(&events), "from azure");
    assert_primary_got_everything(&openai_seen);

    let body = azure_seen.lock().unwrap()[0].clone();
    assert_eq!(body["model"], "gpt-4o-mini-prod");
    assert_eq!(body["presence_penalty"], 0.6);
    assert_eq!(body["frequency_penalty"], 0.4);
    assert_eq!(body["logit_bias"]["50256"], -100);
    assert_eq!(body["seed"], 42);
    assert_eq!(body["temperature"], 0.3);
    assert_eq!(body["top_p"], 0.9);
    assert_eq!(body["max_tokens"], 64);
    assert_eq!(body["stop"], json!(["END"]));
    assert_eq!(warnings(&events), "", "nothing was dropped");
    assert_no_keys(&events);
}

/// A node on `model` with `temperature` and `top_p` both set.
fn sampled(provider: &str, model: &str) -> Arc<Graph> {
    graph_of(json!({"provider": provider, "name": model,
                    "completion_params": {"temperature": 0.3, "top_p": 0.9, "max_tokens": 64}}))
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_on_bedrock_as_the_primary_gets_the_temperature_without_top_p() {
    let (bedrock, seen) = serve(200, "application/vnd.amazon.eventstream", bedrock_stream("from claude")).await;
    let models = registry("http://127.0.0.1:9", "http://127.0.0.1:9", "http://127.0.0.1:9", &bedrock);
    for model in [CLAUDE, "us.anthropic.claude-sonnet-4-6"] {
        let events = run_graph(sampled("bedrock", model), models.clone()).await;
        assert_eq!(text(&events), "from claude");
        let body = seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!(body["inferenceConfig"]["temperature"], 0.3);
        assert!(body["inferenceConfig"].get("topP").is_none(), "{body}");
        let warnings = warnings(&events);
        assert!(warnings.contains("`top_p`") && warnings.contains(model) && !warnings.contains("0.9"), "{warnings}");
        assert_no_keys(&events);
    }
    // Claude Sonnet 4 takes both.
    let events = run_graph(sampled("bedrock", "us.anthropic.claude-sonnet-4-20250514-v1:0"), models).await;
    let body = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(body["inferenceConfig"]["topP"], 0.9);
    assert_eq!(warnings(&events), "");
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_on_the_anthropic_api_gets_the_temperature_without_top_p_as_primary_and_fallback() {
    let (anthropic, seen) = serve(200, "text/event-stream", anthropic_stream("from claude")).await;
    let models = registry_with_anthropic(
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        &anthropic,
    );
    let events = run_graph(sampled("anthropic", "claude-sonnet-4-6"), models.clone()).await;
    assert_eq!(text(&events), "from claude");
    let body = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(body["temperature"], 0.3);
    assert!(body.get("top_p").is_none(), "{body}");
    assert!(warnings(&events).contains("`top_p`"), "{}", warnings(&events));

    let events = run_graph(sampled("anthropic", "claude-3-5-haiku-20241022"), models).await;
    let body = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(body["top_p"], 0.9);
    assert_eq!(warnings(&events), "");

    let (openai, openai_seen) = unavailable().await;
    let models =
        registry_with_anthropic(&openai, "http://127.0.0.1:9", "http://127.0.0.1:9", "http://127.0.0.1:9", &anthropic);
    let events = run(json!({"provider": "anthropic", "name": "claude-haiku-4-5"}), models).await;
    assert_eq!(text(&events), "from claude");
    assert_primary_got_everything(&openai_seen);
    let body = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(body["temperature"], 0.3);
    assert!(body.get("top_p").is_none(), "{body}");
    assert!(body.get("presence_penalty").is_none(), "{body}");
    assert!(warnings(&events).contains("`top_p`"), "{}", warnings(&events));
    assert_no_keys(&events);
}

/// A providers file in which `openai` has its key and `gemini` has none, as when a
/// project lists a provider it does not use in this environment.
fn registry_without_gemini_key(openai: &str) -> ModelRegistry {
    let config = ProvidersConfig::from_value(json!({"providers": [
        {"name": "openai", "kind": "openai", "base_url": format!("{openai}/v1"), "api_key_env": "OPENAI_API_KEY"},
        {"name": "gemini", "kind": "gemini", "base_url": "http://127.0.0.1:9", "api_key_env": "GEMINI_API_KEY"}
    ]}))
    .unwrap();
    let vars = vec![("OPENAI_API_KEY".to_owned(), OPENAI_KEY.to_owned())];
    ModelRegistry::from_config_with_vars(&config, &vars).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_without_its_key_that_no_node_uses_does_not_stop_the_run() {
    let (openai, _) = serve(200, "text/event-stream", openai_stream("hello")).await;
    let graph = graph_of(json!({"provider": "openai", "name": "gpt-4o-mini"}));
    let events = run_graph(graph, registry_without_gemini_key(&openai)).await;
    assert_eq!(text(&events), "hello");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_without_its_key_that_a_node_uses_fails_naming_the_variable() {
    let (openai, seen) = serve(200, "text/event-stream", openai_stream("hello")).await;
    let graph = graph_of(json!({"provider": "gemini", "name": "gemini-2.5-flash"}));
    let events = run_graph(graph, registry_without_gemini_key(&openai)).await;
    assert!(matches!(events.last(), Some(Event::RunFailed { .. })), "{events:?}");
    assert!(format!("{events:?}").contains("GEMINI_API_KEY"), "{events:?}");
    assert!(seen.lock().unwrap().is_empty(), "no other provider answered in its place");
}

/// A fallback is built when a call fails over to it: a primary that answers never
/// reads the fallback's key, and a primary that fails over to a fallback without
/// its key ends the run naming the variable (the failure is not swallowed).
#[tokio::test(flavor = "multi_thread")]
async fn a_fallback_without_its_key_fails_only_when_the_call_fails_over_to_it() {
    let fallback = json!({"provider": "gemini", "name": "gemini-2.5-flash"});

    let (openai, _) = serve(200, "text/event-stream", openai_stream("primary")).await;
    let events = run(fallback.clone(), registry_without_gemini_key(&openai)).await;
    assert_eq!(text(&events), "primary");

    let (openai, _) = unavailable().await;
    let events = run(fallback, registry_without_gemini_key(&openai)).await;
    assert!(matches!(events.last(), Some(Event::RunFailed { .. })), "{events:?}");
    assert!(format!("{events:?}").contains("GEMINI_API_KEY"), "{events:?}");
}
