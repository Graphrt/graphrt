//! The query a SQL node ran is recorded as the source of the facts read from it, without the
//! author writing it twice and without credentials or secret parameters.
#![cfg(feature = "fact-set")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;

use futures::FutureExt;
use futures::StreamExt;
use graphrt_core::Workflow;
use graphrt_core::engine::{Engine, RunInput};
use graphrt_core::event::Event;
use graphrt_core::graph::Graph;
use graphrt_core::node::{Node, NodeContext, NodeOutput, NodeResult, Registry};
use graphrt_core::nodes::register_builtins;
use graphrt_core::value::Value;
use serde_json::json;

/// Stands in for a database plugin (`postgres.query`): rows come back as `data.rows`.
#[derive(Debug)]
struct Database;
impl Node for Database {
    fn run(&self, _ctx: NodeContext) -> futures::future::BoxFuture<'_, NodeResult> {
        async move {
            let rows = json!([{ "region": "west", "total": 1250.5 }, { "region": "east", "total": 900 }]);
            Ok(NodeOutput::new().with("data", Value::from_json(json!({ "rows": rows, "row_count": 2 }))).into())
        }
        .boxed()
    }
}

async fn run(doc: serde_json::Value) -> Vec<Event> {
    let mut registry = Registry::with_builtins();
    register_builtins(&mut registry);
    registry.register("postgres.query", |_| Ok(Arc::new(Database)));
    let workflow = Workflow::from_value(doc).expect("valid document");
    let graph = Arc::new(Graph::build(workflow, &registry).expect("valid graph"));
    Engine::new(graph).run(RunInput::new().input("region", "west")).collect().await
}

fn document(facts: serde_json::Value) -> serde_json::Value {
    json!({ "graph": {
        "nodes": [
            { "id": "start", "type": "start", "variables": [{ "variable": "region", "type": "text-input" }] },
            { "id": "db", "type": "postgres.query",
              "sql": "SELECT region, sum(total) AS total FROM orders WHERE region = $1 GROUP BY region",
              "params": ["{{#start.region#}}", "{{#env.db_password#}}"],
              "url": "postgres://app:hunter2@db.example.com:5432/sales?sslmode=require" },
            { "id": "facts", "type": "fact-set", "facts": facts },
            { "id": "end", "type": "end", "outputs": [{ "variable": "facts", "value_selector": ["facts", "facts"] }] }
        ],
        "edges": [
            { "source": "start", "target": "db" },
            { "source": "db", "target": "facts" },
            { "source": "facts", "target": "end" }
        ]
    }, "env": [{ "name": "db_password", "type": "secret", "value": "s3cret-pass" }] })
}

fn facts_of(events: &[Event]) -> serde_json::Value {
    match events.last().expect("events") {
        Event::RunSucceeded { outputs, .. } => outputs["facts"].to_json(),
        other => panic!("run failed: {other:?}"),
    }
}

#[tokio::test]
async fn a_fact_read_from_a_sql_node_records_its_query_params_and_connection() {
    let events = run(document(json!([
        { "id": "west", "value": ["db", "data", "rows", "0", "total"], "source": { "row": 1, "column": "total" } }
    ])))
    .await;
    let facts = facts_of(&events);
    let source = &facts[0]["source"];
    assert_eq!(source["node"], "db");
    assert_eq!(source["query"], "SELECT region, sum(total) AS total FROM orders WHERE region = $1 GROUP BY region");
    assert_eq!(source["params"], json!(["west", "[secret]"]));
    assert_eq!(source["connection"], "postgres url=postgres://db.example.com:5432/sales");
    assert_eq!(source["row"], 1);
    // Neither the password of the URL nor the secret parameter is anywhere in the run.
    let everything = format!("{events:?}");
    assert!(!everything.contains("hunter2") && !everything.contains("s3cret-pass"), "a secret leaked");
}

#[tokio::test]
async fn a_table_of_a_sql_node_records_the_query_on_every_cell() {
    let mut doc = document(json!([]));
    doc["graph"]["nodes"][2] = json!({ "id": "facts", "type": "fact-set",
        "tables": [{ "id": "orders", "from": ["db", "data", "rows"], "key": "region", "columns": ["total"] }] });
    let facts = facts_of(&run(doc).await);
    assert_eq!(facts.as_array().unwrap().len(), 2);
    for fact in facts.as_array().unwrap() {
        assert!(fact["source"]["query"].as_str().unwrap().starts_with("SELECT region"), "{fact}");
        assert_eq!(fact["source"]["column"], "total");
    }
    assert_eq!(facts[1]["id"], "orders.east.total");
    assert_eq!(facts[1]["source"]["row"], 2);
}

#[tokio::test]
async fn capture_sql_false_and_an_own_query_are_respected() {
    let mut doc = document(json!([{ "id": "a", "value": ["db", "data", "row_count"] }]));
    doc["graph"]["nodes"][2]["capture_sql"] = json!(false);
    assert!(facts_of(&run(doc).await)[0]["source"].get("query").is_none());
    let doc = document(json!([{ "id": "a", "value": ["db", "data", "row_count"], "source": { "query": "my own" } }]));
    let facts = facts_of(&run(doc).await);
    assert_eq!(facts[0]["source"]["query"], "my own");
    assert!(facts[0]["source"].get("params").is_none());
}
