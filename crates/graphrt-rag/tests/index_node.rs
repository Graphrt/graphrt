//! The `knowledge-index` node and `scope: user` datasets through the real engine.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;

use futures::StreamExt;
use graphrt_core::engine::{Engine, RunInput};
use graphrt_core::event::Event;
use graphrt_core::graph::Graph;
use graphrt_core::node::{Registry, Services};
use graphrt_core::{Value, Workflow};
use graphrt_rag::{DatasetScope, HashEmbedder, KnowledgeBase, KnowledgeConfig, MemoryStore, RetrievalRequest};
use serde_json::json;

fn registry() -> Registry {
    let mut registry = Registry::with_builtins();
    graphrt_rag::register(&mut registry);
    registry
}

/// start (inputs `id`, `text`, `docs`) -> `ix` (the given config) -> end (the report).
fn index_workflow(index: serde_json::Value) -> Arc<Graph> {
    let mut node = json!({"id": "ix", "type": "knowledge-index"});
    if let (Some(obj), Some(extra)) = (node.as_object_mut(), index.as_object()) {
        for (k, v) in extra {
            obj.insert(k.clone(), v.clone());
        }
    }
    let doc = json!({"graph": {
        "nodes": [
            {"id": "start", "type": "start", "variables": [
                {"variable": "id", "type": "string", "required": false},
                {"variable": "text", "type": "string", "required": false},
                {"variable": "kind", "type": "string", "required": false},
                {"variable": "docs", "type": "array[object]", "required": false}
            ]},
            node,
            {"id": "end", "type": "end", "outputs": [
                {"variable": "stored", "value_selector": ["ix", "stored"]},
                {"variable": "skipped", "value_selector": ["ix", "skipped"]},
                {"variable": "removed", "value_selector": ["ix", "removed"]},
                {"variable": "document_ids", "value_selector": ["ix", "document_ids"]}
            ]}
        ],
        "edges": [{"source": "start", "target": "ix"}, {"source": "ix", "target": "end"}]
    }});
    Arc::new(Graph::build(Workflow::from_value(doc).unwrap(), &registry()).unwrap())
}

fn search_workflow(datasets: &[&str]) -> Arc<Graph> {
    let doc = json!({"graph": {
        "nodes": [
            {"id": "start", "type": "start", "variables": [{"variable": "q", "type": "string", "required": true}]},
            {"id": "kr", "type": "knowledge-retrieval", "query_variable_selector": ["start", "q"],
             "dataset_ids": datasets, "multiple_retrieval_config": {"top_k": 10}},
            {"id": "end", "type": "end", "outputs": [{"variable": "result", "value_selector": ["kr", "result"]}]}
        ],
        "edges": [{"source": "start", "target": "kr"}, {"source": "kr", "target": "end"}]
    }});
    Arc::new(Graph::build(Workflow::from_value(doc).unwrap(), &registry()).unwrap())
}

/// `wardrobe` per user, `catalog` shared.
fn knowledge_base() -> KnowledgeBase {
    let config = KnowledgeConfig::from_json(
        &json!({
            "embedders": {"h": {"type": "hash", "dimensions": 256}},
            "stores": {"mem": {"type": "memory"}},
            "datasets": [
                {"id": "wardrobe", "store": "mem", "embedder": "h", "scope": "user"},
                {"id": "catalog", "store": "mem", "embedder": "h"}
            ]
        })
        .to_string(),
    )
    .unwrap();
    config.build().unwrap()
}

async fn finish(graph: Arc<Graph>, kb: &KnowledgeBase, input: RunInput) -> Event {
    let engine = Engine::new(graph).with_services(Services::new().with(kb.clone()));
    let events: Vec<Event> = engine.run(input).collect().await;
    events.last().cloned().unwrap()
}

fn outputs(event: &Event) -> &indexmap::IndexMap<String, Value> {
    match event {
        Event::RunSucceeded { outputs, .. } => outputs,
        other => panic!("expected success, got {other:?}"),
    }
}

fn failure(event: &Event) -> (String, String) {
    match event {
        Event::RunFailed { error, error_type, .. } => (error.clone(), error_type.clone()),
        other => panic!("expected failure, got {other:?}"),
    }
}

fn as_user(input: RunInput, user: &str) -> RunInput {
    input.sys("user_id", user)
}

fn inline_upsert() -> serde_json::Value {
    json!({"dataset_id": "wardrobe", "document": {
        "document_id": "{{#start.id#}}",
        "title": "item {{#start.id#}}",
        "text": "{{#start.text#}}",
        "metadata": {"kind": "{{#start.kind#}}", "source": "test"}
    }})
}

async fn search(kb: &KnowledgeBase, datasets: &[&str], user: Option<&str>, query: &str) -> Event {
    let mut input = RunInput::new().input("q", query);
    if let Some(user) = user {
        input = as_user(input, user);
    }
    finish(search_workflow(datasets), kb, input).await
}

fn ids(event: &Event) -> Vec<String> {
    outputs(event)["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit.get_path(&["document_id"]).unwrap().to_text())
        .collect()
}

#[tokio::test]
async fn a_user_dataset_keeps_each_users_documents_apart() {
    let kb = knowledge_base();
    let graph = index_workflow(inline_upsert());
    let add = |user: &str, id: &str, text: &str| {
        as_user(RunInput::new().input("id", id).input("text", text).input("kind", "top"), user)
    };
    let done = finish(graph.clone(), &kb, add("alice", "w1", "white linen shirt with long sleeves")).await;
    assert_eq!(outputs(&done)["stored"], Value::Int(1));
    assert_eq!(outputs(&done)["document_ids"], Value::array([Value::from("w1")]));
    // Bob uses the same document id: it is his own document, not a replacement of Alice's.
    let done = finish(graph, &kb, add("bob", "w1", "black denim jacket")).await;
    assert_eq!(outputs(&done)["stored"], Value::Int(1));
    assert_eq!(outputs(&done)["removed"], Value::Int(0), "Alice's w1 is untouched");

    let alice = search(&kb, &["wardrobe"], Some("alice"), "white linen shirt").await;
    let hits = outputs(&alice)["result"].as_array().unwrap().to_vec();
    assert_eq!(hits.len(), 1, "Alice sees only her item: {hits:?}");
    assert!(hits[0].get_path(&["content"]).unwrap().to_text().contains("linen"));
    assert_eq!(hits[0].get_path(&["dataset_id"]), Some(Value::from("wardrobe")), "the dataset, not the partition");
    assert_eq!(hits[0].get_path(&["metadata", "kind"]), Some(Value::from("top")));
    assert_eq!(hits[0].get_path(&["title"]), Some(Value::from("item w1")));

    let bob = search(&kb, &["wardrobe"], Some("bob"), "white linen shirt").await;
    let hits = outputs(&bob)["result"].as_array().unwrap().to_vec();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].get_path(&["content"]).unwrap().to_text().contains("denim"), "Bob never sees Alice's shirt");

    let carol = search(&kb, &["wardrobe"], Some("carol"), "white linen shirt").await;
    assert!(ids(&carol).is_empty());
}

#[tokio::test]
async fn a_run_without_a_user_cannot_read_or_write_a_user_dataset() {
    let kb = knowledge_base();
    let graph = index_workflow(inline_upsert());
    let failed = finish(graph, &kb, RunInput::new().input("id", "w1").input("text", "shirt")).await;
    let (error, kind) = failure(&failed);
    assert_eq!(kind, "invalid_input");
    assert!(error.contains("per user") && error.contains("sys.user_id"), "{error}");

    let failed = search(&kb, &["catalog", "wardrobe"], None, "shirt").await;
    let (error, _) = failure(&failed);
    assert!(error.contains("`wardrobe` is per user"), "{error}");

    // The same id from two sources is two users.
    let graph = index_workflow(inline_upsert());
    let input = as_user(RunInput::new().input("id", "w1").input("text", "red scarf").input("kind", "x"), "42");
    finish(graph, &kb, input.sys("user_source", "user")).await;
    let request = RetrievalRequest::new("red scarf", vec!["wardrobe".into()]);
    assert_eq!(kb.retrieve_as(&request, Some("user/42")).await.unwrap().len(), 1);
    assert!(kb.retrieve_as(&request, Some("api/42")).await.unwrap().is_empty());
    assert!(kb.retrieve(&request).await.is_err(), "no user, no search");
}

#[tokio::test]
async fn a_shared_dataset_is_written_and_read_by_every_run() {
    let kb = knowledge_base();
    let graph = index_workflow(json!({"dataset_id": "catalog", "documents_selector": ["start", "docs"]}));
    let docs = json!([
        {"document_id": "p1", "title": "Shirt", "text": "white formal shirt", "metadata": {"price": 189000}},
        {"document_id": "p2", "text": "black leather shoes"}
    ]);
    let done = finish(graph.clone(), &kb, RunInput::new().input("docs", Value::from_json(docs.clone()))).await;
    assert_eq!(outputs(&done)["stored"], Value::Int(2));
    // Unchanged documents are not embedded again.
    let again = finish(graph, &kb, RunInput::new().input("docs", Value::from_json(docs))).await;
    assert_eq!(outputs(&again)["stored"], Value::Int(0));
    assert_eq!(outputs(&again)["skipped"], Value::Int(2));

    let found = search(&kb, &["catalog"], None, "white formal shirt").await;
    assert_eq!(ids(&found).first().map(String::as_str), Some("p1"));
    let found = search(&kb, &["catalog"], Some("anyone"), "white formal shirt").await;
    let hits = outputs(&found)["result"].as_array().unwrap().to_vec();
    assert_eq!(hits[0].get_path(&["metadata", "price"]), Some(Value::Int(189_000)));
}

#[tokio::test]
async fn replacing_and_deleting_a_document_report_the_chunks() {
    let kb = knowledge_base();
    let upsert = index_workflow(inline_upsert());
    let add = |text: &str| as_user(RunInput::new().input("id", "w1").input("text", text).input("kind", "top"), "alice");
    finish(upsert.clone(), &kb, add("green wool sweater")).await;
    let replaced = finish(upsert, &kb, add("blue cotton sweater")).await;
    assert_eq!(outputs(&replaced)["stored"], Value::Int(1));
    assert_eq!(outputs(&replaced)["removed"], Value::Int(1), "the old version is gone");
    assert_eq!(ids(&search(&kb, &["wardrobe"], Some("alice"), "sweater").await), vec!["w1".to_owned()]);

    let delete =
        index_workflow(json!({"dataset_id": "wardrobe", "operation": "delete", "documents_selector": ["start", "id"]}));
    // Bob cannot delete Alice's document: his delete finds nothing in his partition.
    let bobs = finish(delete.clone(), &kb, as_user(RunInput::new().input("id", "w1"), "bob")).await;
    assert_eq!(outputs(&bobs)["removed"], Value::Int(0));
    let hers = finish(delete, &kb, as_user(RunInput::new().input("id", "w1"), "alice")).await;
    assert_eq!(outputs(&hers)["removed"], Value::Int(1));
    assert!(ids(&search(&kb, &["wardrobe"], Some("alice"), "sweater").await).is_empty());
}

#[tokio::test]
async fn invalid_batches_write_nothing() {
    let kb = knowledge_base();
    let graph =
        index_workflow(json!({"dataset_id": "catalog", "documents_selector": ["start", "docs"], "max_documents": 2}));
    let cases = [
        (
            json!([{"document_id": "a", "text": "x"}, {"document_id": "b", "text": "y"}, {"document_id": "c", "text": "z"}]),
            "max_documents",
        ),
        (json!([{"document_id": "a", "text": "ok"}, {"document_id": "a", "text": "again"}]), "listed twice"),
        (json!([{"document_id": "a", "text": "ok"}, {"document_id": "b", "text": "  "}]), "has no text"),
        (
            json!([{"document_id": "a", "text": "ok"}, {"document_id": "b", "text": "y", "price": 3}]),
            "unknown field `price`",
        ),
        (json!([{"document_id": "a", "text": "ok", "metadata": {"chunk_index": 3}}]), "set by the knowledge base"),
        (json!([{"document_id": "", "text": "ok"}]), "document id"),
        (json!([{"document_id": "a", "text": "ok", "metadata": "no"}]), "must be an object"),
    ];
    for (docs, expected) in cases {
        let failed = finish(graph.clone(), &kb, RunInput::new().input("docs", Value::from_json(docs))).await;
        let (error, kind) = failure(&failed);
        assert_eq!(kind, "invalid_input", "{error}");
        assert!(error.contains(expected), "expected `{expected}` in {error}");
    }
    let long =
        index_workflow(json!({"dataset_id": "catalog", "documents_selector": ["start", "docs"], "max_text_chars": 5}));
    let failed = finish(
        long,
        &kb,
        RunInput::new().input("docs", Value::from_json(json!([{"document_id": "a", "text": "too long"}]))),
    )
    .await;
    assert!(failure(&failed).0.contains("max_text_chars"));
    assert!(ids(&search(&kb, &["catalog"], None, "ok x y z").await).is_empty(), "nothing was written");
}

#[tokio::test]
async fn secrets_are_never_indexed() {
    let kb = knowledge_base();
    let graph =
        index_workflow(json!({"dataset_id": "catalog", "document": {"document_id": "a", "text": "{{#start.text#}}"}}));
    let failed = finish(graph, &kb, RunInput::new().input("text", Value::Secret("hunter2".into()))).await;
    assert!(failure(&failed).0.contains("secret"));
}

#[test]
fn configuration_errors_are_reported_when_the_workflow_loads() {
    let build = |index: serde_json::Value| {
        let mut node = json!({"id": "ix", "type": "knowledge-index"});
        for (k, v) in index.as_object().unwrap() {
            node[k] = v.clone();
        }
        let doc = json!({"graph": {"nodes": [{"id": "start", "type": "start"}, node], "edges": [{"source": "start", "target": "ix"}]}});
        Graph::build(Workflow::from_value(doc).unwrap(), &registry()).map(|_| ()).unwrap_err().to_string()
    };
    assert!(build(json!({"dataset_id": "d"})).contains("exactly one of"));
    assert!(
        build(json!({"dataset_id": "d", "document": {"document_id": "a"}})).contains("`document.text` is required")
    );
    assert!(
        build(json!({"dataset_id": "d", "document": {"document_id": "a", "text": "t"}, "max_documents": 0}))
            .contains("max_documents")
    );
    assert!(build(json!({"dataset_id": " ", "document": {"document_id": "a", "text": "t"}})).contains("dataset_id"));
    // A delete needs only the id.
    let doc = json!({"graph": {"nodes": [{"id": "start", "type": "start"},
        {"id": "ix", "type": "knowledge-index", "dataset_id": "d", "operation": "delete", "document": {"document_id": "a"}}],
        "edges": [{"source": "start", "target": "ix"}]}});
    assert!(Graph::build(Workflow::from_value(doc).unwrap(), &registry()).is_ok());
}

#[test]
fn user_scope_needs_a_store_and_a_plain_id() {
    let build = |datasets: serde_json::Value| {
        KnowledgeConfig::from_json(
            &json!({"embedders": {"h": {"type": "hash"}}, "stores": {"m": {"type": "memory"}}, "datasets": datasets})
                .to_string(),
        )
        .unwrap()
        .build()
        .map(|_| ())
        .unwrap_err()
        .to_string()
    };
    let error =
        build(json!([{"id": "r", "scope": "user", "retriever": {"type": "http", "url": "http://127.0.0.1:9/x"}}]));
    assert!(error.contains("store-backed"), "{error}");
    let error = build(json!([{"id": "a|b", "store": "m", "scope": "user"}]));
    assert!(error.contains("must not contain"), "{error}");
    let error = build(json!([{"id": "w", "store": "m", "scope": "user"}, {"id": "w|api/alice", "store": "m"}]));
    assert!(error.contains("reserved"), "{error}");
}

#[tokio::test]
async fn management_calls_leave_user_datasets_alone() {
    let mut kb = KnowledgeBase::new().with_store_dataset(
        "notes",
        Arc::new(MemoryStore::new()),
        Arc::new(HashEmbedder::new(64)),
        None,
    );
    kb.set_scope("notes", DatasetScope::User).unwrap();
    assert!(kb.ingestor("notes").is_none());
    assert!(!kb.is_managed("notes"));
    assert!(kb.list_documents("notes", 10, None).await.is_err());
    let details = kb.dataset_details();
    assert_eq!(details[0].scope, DatasetScope::User);
}
