//! The `knowledge-list` node through the real engine: pages, filters, one
//! document by id, and `scope: user` datasets.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;

use futures::StreamExt;
use graphrt_core::engine::{Engine, RunInput};
use graphrt_core::event::Event;
use graphrt_core::graph::Graph;
use graphrt_core::node::{Registry, Services};
use graphrt_core::{Value, Workflow};
use graphrt_rag::{ChunkerConfig, Document, KnowledgeBase, KnowledgeConfig};
use serde_json::json;

fn registry() -> Registry {
    let mut registry = Registry::with_builtins();
    graphrt_rag::register(&mut registry);
    registry
}

/// start (inputs `id`, `cursor`, `limit`, `category`) -> `ls` (the given config) -> end.
fn list_workflow(config: serde_json::Value) -> Arc<Graph> {
    let mut node = json!({"id": "ls", "type": "knowledge-list"});
    for (k, v) in config.as_object().unwrap() {
        node[k] = v.clone();
    }
    let doc = json!({"graph": {
        "nodes": [
            {"id": "start", "type": "start", "variables": [
                {"variable": "id", "type": "string", "required": false},
                {"variable": "cursor", "type": "string", "required": false},
                {"variable": "limit", "type": "string", "required": false},
                {"variable": "category", "type": "string", "required": false}
            ]},
            node,
            {"id": "end", "type": "end", "outputs": [
                {"variable": "documents", "value_selector": ["ls", "documents"]},
                {"variable": "next", "value_selector": ["ls", "next"]},
                {"variable": "document", "value_selector": ["ls", "document"]}
            ]}
        ],
        "edges": [{"source": "start", "target": "ls"}, {"source": "ls", "target": "end"}]
    }});
    Arc::new(Graph::build(Workflow::from_value(doc).unwrap(), &registry()).unwrap())
}

/// `wardrobe` per user, `catalog` shared.
fn knowledge_base() -> KnowledgeBase {
    let config = KnowledgeConfig::from_json(
        &json!({
            "embedders": {"h": {"type": "hash", "dimensions": 64}},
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

fn doc(dataset: &str, id: &str, text: &str, metadata: serde_json::Value) -> Document {
    let serde_json::Value::Object(metadata) = metadata else { panic!("metadata must be an object") };
    Document::new(dataset, id, text).title(format!("title {id}")).metadata(metadata)
}

async fn add(kb: &KnowledgeBase, user: Option<&str>, document: Document) {
    kb.upsert_document_as(&document, user).await.unwrap();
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

fn ids(event: &Event) -> Vec<String> {
    outputs(event)["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d.get_path(&["document_id"]).unwrap().to_text())
        .collect()
}

fn next(event: &Event) -> Option<String> {
    match &outputs(event)["next"] {
        Value::Null => None,
        other => Some(other.to_text()),
    }
}

#[tokio::test]
async fn a_user_dataset_lists_the_runs_user_only() {
    let kb = knowledge_base();
    for (id, text) in [("w1", "white linen shirt"), ("w2", "navy chinos"), ("w3", "brown loafers")] {
        add(&kb, Some("api/alice"), doc("wardrobe", id, text, json!({"category": "x"}))).await;
    }
    // Bob has his own w1.
    add(&kb, Some("api/bob"), doc("wardrobe", "w1", "black denim jacket", json!({}))).await;

    let graph = list_workflow(json!({"dataset_id": "wardrobe"}));
    let alice = finish(graph.clone(), &kb, RunInput::new().sys("user_id", "alice")).await;
    assert_eq!(ids(&alice), ["w1", "w2", "w3"]);
    assert_eq!(next(&alice), None);
    let first = &outputs(&alice)["documents"].as_array().unwrap()[0];
    assert_eq!(first.get_path(&["text"]), Some(Value::from("white linen shirt")));
    assert_eq!(first.get_path(&["title"]), Some(Value::from("title w1")));
    assert_eq!(first.get_path(&["metadata", "category"]), Some(Value::from("x")));
    assert_eq!(first.get_path(&["metadata", "chunk_index"]), None, "per chunk keys are left out");

    let bob = finish(graph.clone(), &kb, RunInput::new().sys("user_id", "bob")).await;
    assert_eq!(ids(&bob), ["w1"]);
    let text = outputs(&bob)["documents"].as_array().unwrap()[0].get_path(&["text"]).unwrap().to_text();
    assert_eq!(text, "black denim jacket", "Bob never sees Alice's w1");

    let carol = finish(graph.clone(), &kb, RunInput::new().sys("user_id", "carol")).await;
    assert!(ids(&carol).is_empty());
    // The same id from another source is another user.
    let verified = finish(graph.clone(), &kb, RunInput::new().sys("user_id", "alice").sys("user_source", "user")).await;
    assert!(ids(&verified).is_empty());

    let (error, kind) = failure(&finish(graph, &kb, RunInput::new()).await);
    assert_eq!(kind, "invalid_input");
    assert!(error.contains("per user") && error.contains("sys.user_id"), "{error}");

    // One document by id, in the user's partition only.
    let get = list_workflow(json!({"dataset_id": "wardrobe", "document_id": "{{#start.id#}}"}));
    let found = finish(get.clone(), &kb, RunInput::new().input("id", "w2").sys("user_id", "alice")).await;
    assert_eq!(outputs(&found)["document"].get_path(&["text"]), Some(Value::from("navy chinos")));
    assert_eq!(ids(&found), ["w2"]);
    let missing = finish(get.clone(), &kb, RunInput::new().input("id", "w2").sys("user_id", "bob")).await;
    assert_eq!(outputs(&missing)["document"], Value::Null);
    assert!(ids(&missing).is_empty());
    let (_, kind) = failure(&finish(get, &kb, RunInput::new().input("id", "w2")).await);
    assert_eq!(kind, "invalid_input", "no user, no read");
}

#[tokio::test]
async fn a_shared_dataset_pages_with_a_metadata_filter() {
    let kb = knowledge_base();
    let items = [("p1", "shoes"), ("p2", "shirt"), ("p3", "shoes"), ("p4", "bag"), ("p5", "shoes"), ("p6", "shirt")];
    for (id, category) in items {
        add(&kb, None, doc("catalog", id, &format!("{category} {id}"), json!({"category": category, "price": 100})))
            .await;
    }
    let graph = list_workflow(json!({
        "dataset_id": "catalog",
        "limit": "{{#start.limit#}}",
        "after": "{{#start.cursor#}}",
        "metadata_filtering_conditions": {"conditions": [
            {"name": "category", "comparison_operator": "is", "value": "{{#start.category#}}"}
        ]}
    }));
    let mut seen = Vec::new();
    let mut cursor = String::new();
    let mut pages = 0;
    loop {
        let input = RunInput::new().input("limit", "2").input("category", "shoes").input("cursor", cursor.as_str());
        let page = finish(graph.clone(), &kb, input).await;
        seen.extend(ids(&page));
        pages += 1;
        match next(&page) {
            Some(n) => cursor = n,
            None => break,
        }
        assert!(pages < 10, "the listing ends");
    }
    assert_eq!(seen, ["p1", "p3", "p5"]);
    assert_eq!(pages, 2);

    // Without a filter or a user, every document of the shared dataset; the default limit.
    let all = finish(list_workflow(json!({"dataset_id": "catalog"})), &kb, RunInput::new().sys("user_id", "x")).await;
    assert_eq!(ids(&all).len(), 6);
    assert_eq!(next(&all), None);
    // A page that ends exactly at the last document says so.
    let exact = finish(list_workflow(json!({"dataset_id": "catalog", "limit": 6})), &kb, RunInput::new()).await;
    assert_eq!((ids(&exact).len(), next(&exact)), (6, None));
    let first = finish(list_workflow(json!({"dataset_id": "catalog", "limit": 5})), &kb, RunInput::new()).await;
    assert_eq!(next(&first).as_deref(), Some("p5"));

    // Get mode honours the filter too.
    let get = list_workflow(json!({"dataset_id": "catalog", "document_id": "p2",
        "metadata_filtering_conditions": {"conditions": [{"name": "category", "comparison_operator": "is", "value": "shoes"}]}}));
    assert_eq!(outputs(&finish(get, &kb, RunInput::new()).await)["document"], Value::Null);

    // A limit that is not a number fails the run with a clear message.
    let bad = finish(graph, &kb, RunInput::new().input("limit", "lots").input("category", "shoes")).await;
    let (error, kind) = failure(&bad);
    assert_eq!(kind, "invalid_input");
    assert!(error.contains("not a number"), "{error}");
}

#[tokio::test]
async fn the_text_comes_back_from_overlapping_chunks() {
    let mut kb = knowledge_base();
    kb.set_chunking(
        "catalog",
        ChunkerConfig { max_chars: 40, overlap: 15, markdown: false, ..ChunkerConfig::default() },
    )
    .unwrap();
    let text = "The first paragraph talks about linen shirts for hot days.\n\n\
                The second one is about wool coats, scarves and the cold season.\n\n\
                A last short line.";
    add(&kb, None, doc("catalog", "long", text, json!({}))).await;
    assert!(kb.document_chunks("catalog", "long").await.unwrap().len() > 3, "the text is split");

    let get = list_workflow(json!({"dataset_id": "catalog", "document_id": "long"}));
    let done = finish(get, &kb, RunInput::new()).await;
    let rebuilt = outputs(&done)["document"].get_path(&["text"]).unwrap().to_text();
    let words = |s: &str| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(words(&rebuilt), words(text), "{rebuilt}");
    assert!(rebuilt.contains("days.\n\nThe second"), "paragraph breaks survive: {rebuilt}");

    // Cut to max_text_chars, and marked.
    let short = list_workflow(json!({"dataset_id": "catalog", "document_id": "long", "max_text_chars": 9}));
    let done = finish(short, &kb, RunInput::new()).await;
    let document = &outputs(&done)["document"];
    assert_eq!(document.get_path(&["text"]), Some(Value::from("The first")));
    assert_eq!(document.get_path(&["truncated"]), Some(Value::Bool(true)));

    // Without text.
    let bare = list_workflow(json!({"dataset_id": "catalog", "include_text": false}));
    let done = finish(bare, &kb, RunInput::new()).await;
    let listed = &outputs(&done)["documents"].as_array().unwrap()[0];
    assert_eq!(listed.get_path(&["text"]), None);
    assert_eq!(listed.get_path(&["document_id"]), Some(Value::from("long")));
}

#[tokio::test]
async fn disabled_documents_are_left_out() {
    let kb = knowledge_base();
    for id in ["a", "b", "c"] {
        add(&kb, None, doc("catalog", id, &format!("text {id}"), json!({}))).await;
    }
    kb.set_document_enabled("catalog", "b", false).await.unwrap();
    let page = finish(list_workflow(json!({"dataset_id": "catalog", "limit": 1})), &kb, RunInput::new()).await;
    assert_eq!((ids(&page), next(&page)), (vec!["a".to_owned()], Some("a".to_owned())));
    let input = RunInput::new().input("cursor", "a");
    let page =
        finish(list_workflow(json!({"dataset_id": "catalog", "limit": 1, "after": "{{#start.cursor#}}"})), &kb, input)
            .await;
    assert_eq!((ids(&page), next(&page)), (vec!["c".to_owned()], None), "b is skipped");
    let get = finish(list_workflow(json!({"dataset_id": "catalog", "document_id": "b"})), &kb, RunInput::new()).await;
    assert_eq!(outputs(&get)["document"], Value::Null);
}

#[tokio::test]
async fn an_unknown_dataset_fails_the_run() {
    let kb = knowledge_base();
    let failed = finish(list_workflow(json!({"dataset_id": "nope"})), &kb, RunInput::new()).await;
    let (error, kind) = failure(&failed);
    assert_eq!(kind, "invalid_input");
    assert!(error.contains("unknown dataset"), "{error}");
}

#[test]
fn configuration_errors_are_reported_when_the_workflow_loads() {
    let build = |config: serde_json::Value| {
        let mut node = json!({"id": "ls", "type": "knowledge-list"});
        for (k, v) in config.as_object().unwrap() {
            node[k] = v.clone();
        }
        let doc = json!({"graph": {"nodes": [{"id": "start", "type": "start"}, node], "edges": [{"source": "start", "target": "ls"}]}});
        Graph::build(Workflow::from_value(doc).unwrap(), &registry()).map(|_| ()).err().map(|e| e.to_string())
    };
    let error = |config| build(config).unwrap_or_default();
    assert!(error(json!({"dataset_id": " "})).contains("dataset_id"));
    assert!(error(json!({"dataset_id": "d", "limit": 0})).contains("between 1 and 100"));
    assert!(error(json!({"dataset_id": "d", "limit": 101})).contains("between 1 and 100"));
    assert!(error(json!({"dataset_id": "d", "limit": "many"})).contains("number or a template"));
    assert!(error(json!({"dataset_id": "d", "document_id": "a", "limit": 5})).contains("leave them out"));
    assert!(error(json!({"dataset_id": "d", "max_text_chars": 0})).contains("max_text_chars"));
    let bad_operator = json!({"dataset_id": "d", "metadata_filtering_conditions": {"conditions": [
        {"name": "a", "comparison_operator": "resembles", "value": 1}]}});
    assert!(error(bad_operator).contains("resembles"));
    assert!(build(json!({"dataset_id": "d", "limit": "20"})).is_none(), "a number in a string is a number");
}
