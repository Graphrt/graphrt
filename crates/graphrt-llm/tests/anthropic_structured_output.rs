//! Native structured output and `effort` for Anthropic: what reaches the API and what comes back.
//! Against an in-test HTTP server that keeps the request it was sent and answers with a recorded stream.

#![cfg(feature = "anthropic")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::{Arc, Mutex};

use futures::StreamExt;
use graphrt_core::tool::ToolSpec;
use graphrt_llm::anthropic::{AnthropicConfig, AnthropicModel};
use graphrt_llm::{ChatDelta, ChatModel, ChatRequest, Message, ResponseFormat, ToolChoice};
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Serves one SSE answer made of `events` and returns the address and the request body it received.
async fn serve(events: Vec<Json>) -> (String, Arc<Mutex<Json>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Json::Null));
    let keep = seen.clone();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut received: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 16384];
        let body = loop {
            let n = socket.read(&mut chunk).await.unwrap_or(0);
            received.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&received).to_string();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let wanted: usize = head
                    .lines()
                    .find_map(|line| {
                        line.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())
                    })
                    .unwrap_or(0);
                if body.len() >= wanted || n == 0 {
                    break body.to_owned();
                }
            }
            if n == 0 {
                break String::new();
            }
        };
        *keep.lock().unwrap() = serde_json::from_str(&body).unwrap_or(Json::Null);
        let sse: String =
            events.iter().map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap())).collect();
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            sse.len()
        );
        let _ = socket.write_all(head.as_bytes()).await;
        let _ = socket.write_all(sse.as_bytes()).await;
        let _ = socket.shutdown().await;
    });
    (format!("http://{addr}"), seen)
}

fn model(base_url: String) -> AnthropicModel {
    AnthropicModel::new(AnthropicConfig { base_url, ..AnthropicConfig::new("test-key") }).unwrap()
}

fn text_answer(text: &str) -> Vec<Json> {
    vec![
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 30, "output_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": &text[..text.len() / 2]}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": &text[text.len() / 2..]}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 9}}),
        json!({"type": "message_stop"}),
    ]
}

fn schema() -> Json {
    json!({"type": "object", "required": ["score"], "properties": {"score": {"type": "integer", "minimum": 1, "maximum": 5}}})
}

fn request(model: &str) -> ChatRequest {
    ChatRequest::new(model, vec![Message::system("Rate the text."), Message::user("great")])
        .with_response_format(ResponseFormat::JsonSchema { name: "rating".into(), schema: schema(), strict: true })
}

/// Every delta of the answer.
async fn deltas(model: &AnthropicModel, request: ChatRequest) -> Vec<ChatDelta> {
    let mut stream = model.chat(request).await.unwrap();
    let mut out = Vec::new();
    while let Some(item) = stream.next().await {
        out.push(item.unwrap());
    }
    out
}

fn text_of(deltas: &[ChatDelta]) -> String {
    deltas
        .iter()
        .filter_map(|d| match d {
            ChatDelta::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn the_schema_and_effort_are_sent_in_output_config_and_the_answer_streams() {
    let (url, seen) = serve(text_answer(r#"{"score": 5}"#)).await;
    let out = deltas(&model(url), request("claude-opus-5-5").with_effort("low")).await;
    assert_eq!(text_of(&out), r#"{"score": 5}"#);
    assert!(!out.iter().any(|d| matches!(d, ChatDelta::Warning(_))), "{out:?}");

    let body = seen.lock().unwrap().clone();
    assert_eq!(body["stream"], true);
    assert_eq!(body["system"], "Rate the text.", "the system prompt is not changed");
    assert_eq!(body["output_config"]["effort"], "low");
    let format = &body["output_config"]["format"];
    assert_eq!(format["type"], "json_schema");
    assert_eq!(
        format["schema"],
        json!({"type": "object", "required": ["score"], "additionalProperties": false, "properties": {
            "score": {"type": "integer", "description": "(minimum: 1, maximum: 5)"}
        }})
    );
}

#[tokio::test]
async fn a_model_without_native_structured_output_gets_the_schema_in_the_system_prompt() {
    let (url, seen) = serve(text_answer(r#"{"score": 4}"#)).await;
    let out = deltas(&model(url), request("claude-sonnet-4-5")).await;
    assert_eq!(text_of(&out), r#"{"score": 4}"#);
    let body = seen.lock().unwrap().clone();
    assert!(body.get("output_config").is_none(), "{body}");
    let system = body["system"].as_str().unwrap();
    assert!(system.starts_with("Rate the text.") && system.contains("JSON Schema"), "{system}");
}

#[tokio::test]
async fn a_schema_the_api_refuses_is_sent_in_the_prompt_with_a_warning() {
    let (url, seen) = serve(text_answer("{}")).await;
    let refused = ChatRequest::new("claude-opus-5-5", vec![Message::user("x")]).with_response_format(
        ResponseFormat::JsonSchema { name: "any".into(), schema: json!({"type": "object"}), strict: false },
    );
    let out = deltas(&model(url), refused).await;
    let warning = out.iter().find_map(|d| match d {
        ChatDelta::Warning(w) => Some(w.clone()),
        _ => None,
    });
    assert!(warning.unwrap().contains("lists no properties"));
    assert!(seen.lock().unwrap().get("output_config").is_none());
}

#[tokio::test]
async fn tool_calls_still_stream_with_native_structured_output() {
    let events = vec![
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 30, "output_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "tu1", "name": "lookup", "input": {}}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"q\": "}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "\"rust\"}"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 12}}),
        json!({"type": "message_stop"}),
    ];
    let (url, seen) = serve(events).await;
    let tool = ToolSpec {
        name: "lookup".into(),
        description: "Search".into(),
        parameters: json!({"type": "object", "properties": {"q": {"type": "string"}}}),
        effects: Vec::new(),
    };
    let req = request("claude-sonnet-5-5").with_tools(vec![tool]).with_tool_choice(ToolChoice::Auto);
    let response = graphrt_llm::collect(model(url).chat(req).await.unwrap(), |_| {}).await.unwrap();
    assert_eq!(response.tool_calls.len(), 1);
    assert_eq!(response.tool_calls[0].name, "lookup");
    assert_eq!(Json::Object(response.tool_calls[0].arguments_json().unwrap()), json!({"q": "rust"}));
    let body = seen.lock().unwrap().clone();
    assert_eq!(body["tools"][0]["name"], "lookup");
    assert_eq!(body["output_config"]["format"]["type"], "json_schema");
}
