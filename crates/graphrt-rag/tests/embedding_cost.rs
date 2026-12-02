//! What embedding costs in `knowledge-index` and `knowledge-retrieval`: priced
//! from the providers file, reported as the node's `usage.cost_micros` and
//! checked against the run's cost budget before the embedder is called.

#![cfg(feature = "http")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures::StreamExt;
use graphrt_core::engine::{Engine, Limits, RunInput};
use graphrt_core::event::Event;
use graphrt_core::graph::Graph;
use graphrt_core::node::{Registry, Services};
use graphrt_core::{Value, Workflow};
use graphrt_rag::{EmbeddingPrices, KnowledgeBase, KnowledgeConfig};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// An OpenAI compatible `/embeddings` endpoint that answers every request
/// with one vector per input and, like Gemini's, no `usage`. Counts requests.
async fn embeddings_server() -> (String, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            counted.fetch_add(1, Ordering::SeqCst);
            let raw = read_request(&mut socket).await;
            let body: serde_json::Value =
                serde_json::from_str(raw.split("\r\n\r\n").nth(1).unwrap_or_default()).unwrap_or_default();
            let inputs = body["input"].as_array().map_or(0, Vec::len);
            let data: Vec<_> = (0..inputs).map(|i| json!({"index": i, "embedding": [1.0, 0.5, 0.25]})).collect();
            let body = json!({"data": data}).to_string();
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(body.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    (format!("http://{addr}/v1"), calls)
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = socket.read(&mut chunk).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&buf);
        if let Some(idx) = text.find("\r\n\r\n") {
            let len = text
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0))
                })
                .unwrap_or(0);
            if buf.len() >= idx + 4 + len {
                break;
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// `cloud` (priced under `gem` / `emb`, 1 000 a million tokens: a micro unit a
/// token is a thousand) backs `docs`, the free `hash` embedder backs `free`.
fn knowledge_base(url: &str, priced: bool) -> KnowledgeBase {
    let config = KnowledgeConfig::from_json(
        &json!({
            "embedders": {
                "cloud": {"type": "openai", "base_url": url, "model": "emb", "provider": "gem"},
                "h": {"type": "hash", "dimensions": 3}
            },
            "stores": {"mem": {"type": "memory"}},
            "datasets": [
                {"id": "docs", "store": "mem", "embedder": "cloud"},
                {"id": "free", "store": "mem", "embedder": "h"}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let mut kb = config.build().unwrap();
    kb.set_embedding_prices(EmbeddingPrices::new(move |provider, model| {
        (priced && provider == "gem" && model == "emb").then_some(1_000.0)
    }));
    kb
}

fn registry() -> Registry {
    let mut registry = Registry::with_builtins();
    graphrt_rag::register(&mut registry);
    registry
}

/// start (`text`) -> index `text` into `dataset` -> search `dataset` for `text` -> end.
fn workflow(dataset: &str) -> Arc<Graph> {
    let doc = json!({"graph": {
        "nodes": [
            {"id": "start", "type": "start", "variables": [{"variable": "text", "type": "string", "required": true}]},
            {"id": "ix", "type": "knowledge-index", "dataset_id": dataset,
             "document": {"document_id": "d1", "text": "{{#start.text#}}"}},
            {"id": "kr", "type": "knowledge-retrieval", "query_variable_selector": ["start", "text"],
             "dataset_ids": [dataset]},
            {"id": "end", "type": "end", "outputs": [{"variable": "result", "value_selector": ["kr", "result"]}]}
        ],
        "edges": [
            {"source": "start", "target": "ix"}, {"source": "ix", "target": "kr"}, {"source": "kr", "target": "end"}
        ]
    }});
    Arc::new(Graph::build(Workflow::from_value(doc).unwrap(), &registry()).unwrap())
}

async fn run(kb: KnowledgeBase, dataset: &str, text: &str, max_cost_micros: Option<u64>) -> Vec<Event> {
    let limits = Limits { max_cost_micros, ..Limits::default() };
    let engine = Engine::new(workflow(dataset)).with_services(Services::new().with(kb)).with_limits(limits);
    let mut input = RunInput::new();
    input.inputs.insert("text".into(), Value::from(text));
    engine.run(input).collect().await
}

/// The `usage.cost_micros` and `embedding_tokens` of node `id`.
fn node_cost(events: &[Event], id: &str) -> (Option<u64>, Option<Value>) {
    events
        .iter()
        .find_map(|event| match event {
            Event::NodeSucceeded { node_id, usage, metadata, .. } if node_id.as_ref() == id => {
                Some((usage.map(|u| u.cost_micros), metadata.get("embedding_tokens").cloned()))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("node `{id}` did not succeed: {:?}", events.last()))
}

#[tokio::test]
async fn embedding_is_priced_into_the_usage_of_both_nodes_and_the_run() {
    let (url, calls) = embeddings_server().await;
    // 40 characters: 10 tokens estimated (the server reports none), 10 000 micro units.
    let text = "a".repeat(40);
    let events = run(knowledge_base(&url, true), "docs", &text, None).await;
    assert_eq!(node_cost(&events, "ix"), (Some(10_000), Some(Value::Int(10))));
    assert_eq!(node_cost(&events, "kr"), (Some(10_000), Some(Value::Int(10))));
    match events.last() {
        Some(Event::RunSucceeded { usage, .. }) => assert_eq!(usage.cost_micros, 20_000),
        other => panic!("expected success, got {other:?}"),
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_budget_that_does_not_afford_the_embedding_stops_the_run_before_the_call() {
    let (url, calls) = embeddings_server().await;
    let text = "a".repeat(40);
    // Indexing (10 000) fits, the search after it (10 000 more) does not.
    let events = run(knowledge_base(&url, true), "docs", &text, Some(15_000)).await;
    match events.last() {
        Some(Event::RunFailed { error_type, error, usage, .. }) => {
            assert_eq!(error_type, "limit_exceeded");
            assert!(error.contains("does not afford embedding"), "{error}");
            assert_eq!(usage.cost_micros, 10_000, "what was embedded is counted");
        }
        other => panic!("expected a run stopped by its budget, got {other:?}"),
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the search was refused before the embedder was paid");
}

#[tokio::test]
async fn a_paid_embedder_without_a_price_is_refused_under_a_cost_budget_only() {
    let (url, calls) = embeddings_server().await;
    let events = run(knowledge_base(&url, false), "docs", "shirt", Some(1_000_000)).await;
    match events.last() {
        Some(Event::RunFailed { error_type, error, .. }) => {
            assert_eq!(error_type, "price_missing");
            assert!(error.contains("`cloud` (`gem/emb`)"), "{error}");
        }
        other => panic!("expected price_missing, got {other:?}"),
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // Without a budget the cost is not counted, and the run goes on.
    let events = run(knowledge_base(&url, false), "docs", "shirt", None).await;
    assert!(matches!(events.last(), Some(Event::RunSucceeded { .. })), "{:?}", events.last());
    assert_eq!(node_cost(&events, "ix").0, None);
}

#[tokio::test]
async fn an_in_process_embedder_needs_no_price() {
    let (url, _) = embeddings_server().await;
    let events = run(knowledge_base(&url, false), "free", "shirt", Some(1_000)).await;
    assert!(matches!(events.last(), Some(Event::RunSucceeded { .. })), "{:?}", events.last());
    assert_eq!(node_cost(&events, "kr"), (None, None));
}
