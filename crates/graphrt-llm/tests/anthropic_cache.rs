//! A long system prompt is marked for the Anthropic prompt cache, and the cache tokens come back in the usage.
//! Against an in-test HTTP server that keeps the request it was sent.

#![cfg(feature = "anthropic")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::{Arc, Mutex};

use futures::StreamExt;
use graphrt_core::event::Usage;
use graphrt_llm::anthropic::{AnthropicConfig, AnthropicModel};
use graphrt_llm::{ChatDelta, ChatModel, ChatRequest, Message};
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Serves one SSE answer with cache usage and returns the address and the request it received.
async fn serve() -> (String, Arc<Mutex<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(String::new()));
    let keep = seen.clone();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut received: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 16384];
        loop {
            let n = socket.read(&mut chunk).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            received.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&received).to_string();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let wanted: usize = head
                    .lines()
                    .find_map(|line| {
                        line.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())
                    })
                    .unwrap_or(0);
                if body.len() >= wanted {
                    break;
                }
            }
        }
        *keep.lock().unwrap() = String::from_utf8_lossy(&received).to_string();
        let events = [
            json!({"type": "message_start", "message": {"usage": {"input_tokens": 40, "output_tokens": 1,
                "cache_creation_input_tokens": 0, "cache_read_input_tokens": 9000}}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "ok"}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 7}}),
            json!({"type": "message_stop"}),
        ];
        let body: String =
            events.iter().map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap())).collect();
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        );
        let _ = socket.write_all(head.as_bytes()).await;
        let _ = socket.write_all(body.as_bytes()).await;
        let _ = socket.shutdown().await;
    });
    (format!("http://{addr}"), seen)
}

async fn usage_of(model: &AnthropicModel, request: ChatRequest) -> Usage {
    let mut stream = model.chat(request).await.unwrap();
    let mut last = Usage::default();
    while let Some(item) = stream.next().await {
        if let ChatDelta::Usage(usage) = item.unwrap() {
            last = usage;
        }
    }
    last
}

fn request(system: String) -> ChatRequest {
    ChatRequest::new("claude-haiku-4-5", vec![Message::system(system), Message::user("hi")])
}

#[tokio::test]
async fn a_long_system_prompt_is_sent_with_cache_control_and_the_cache_tokens_are_in_the_usage() {
    let (url, seen) = serve().await;
    let mut config = AnthropicConfig::new("sk-ant-test");
    config.base_url = url;
    let model = AnthropicModel::new(config).unwrap();

    let usage = usage_of(&model, request("Rule of the builder. ".repeat(2_000))).await;

    let sent = seen.lock().unwrap().clone();
    let body: Json = serde_json::from_str(sent.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral", "{body}");
    assert_eq!(usage.cache_read_tokens, 9_000);
    assert_eq!(usage.cache_write_tokens, 0);
    assert_eq!(usage.prompt_tokens, 9_040, "the input of the call counts what the cache served");
    assert_eq!(usage.completion_tokens, 7);
}

#[tokio::test]
async fn the_cache_can_be_turned_off_and_a_short_prompt_is_never_marked() {
    for (system, cache) in [("Rule. ".repeat(2_000), false), ("be brief".to_owned(), true)] {
        let (url, seen) = serve().await;
        let mut config = AnthropicConfig::new("sk-ant-test");
        config.base_url = url;
        config.cache_system = cache;
        let model = AnthropicModel::new(config).unwrap();

        let _ = usage_of(&model, request(system)).await;

        let sent = seen.lock().unwrap().clone();
        let body: Json = serde_json::from_str(sent.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert!(body["system"].is_string(), "{body}");
    }
}
