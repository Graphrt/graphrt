//! The stable routes of `graphrt serve` beyond the runs API, against
//! `docs/schemas/serve-v1.openapi.json`: a scenario calls every operation of the
//! spec on a real router (knowledge base, workspace files, conversations,
//! devices, approvals, webhooks, node catalog, memory, skills, self learning),
//! and every answer must carry a status the spec lists for that operation and a
//! body that validates against the schema the spec gives for that status. An
//! operation the scenario does not reach fails the test too, so a new route
//! cannot be added to the spec without a call that proves it.
#![cfg(all(
    feature = "json-errors",
    feature = "rag",
    feature = "files",
    feature = "conversations",
    feature = "devices",
    feature = "approvals",
    feature = "memory",
    feature = "memory-graph",
    feature = "skills",
    feature = "learning"
))]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request};
use common::FakeModel;
use graphrt_cli::serve::{build_state, discover, router};
use graphrt_cli::setup::{ServiceOptions, WorkspaceOptions};
use graphrt_core::engine::Limits;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const API_KEY: &str = "stable-routes-key";

const DRAFTED: &str = "---\nname: refund-check\ndescription: Checks refunds. Use when a customer asks for money back.\nallowed-tools: orders/lookup\n---\n# Refunds\n\n1. Look the order up before answering.\n";

/// A workflow that waits for a person, so `/v1/approvals` has something to answer.
const APPROVAL: &str = r#"version: "1"
name: approval
graph:
  nodes:
    - { id: start, type: start, variables: [{ variable: amount, type: number, required: true }] }
    - id: review
      type: human-input
      prompt: "Approve {{#start.amount#}}?"
      actions: [{ id: approve, title: Approve }, { id: reject, title: Reject }]
    - { id: yes, type: answer, answer: "approved" }
    - { id: no, type: answer, answer: "rejected" }
  edges:
    - { source: start, target: review }
    - { source: review, target: yes, handle: approve }
    - { source: review, target: no, handle: reject }
"#;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Calls the router and checks each answer against the spec.
struct Harness {
    app: axum::Router,
    spec: Value,
    /// `(METHOD, path template, status)` of every answer seen.
    seen: BTreeSet<(String, String, u16)>,
    validators: BTreeMap<String, jsonschema::Validator>,
}

impl Harness {
    /// Calls `method template` at `uri` and returns the status and the JSON body (`Null` when there is none).
    /// `expect` is the status the scenario means to see.
    async fn call(&mut self, method: Method, template: &str, uri: &str, body: Option<Value>, expect: u16) -> Value {
        let mut request =
            Request::builder().method(method.clone()).uri(uri).header("authorization", format!("Bearer {API_KEY}"));
        let request = match &body {
            Some(body) => request.header("content-type", "application/json").body(Body::from(body.to_string())),
            None => {
                request = request.header("content-type", "application/json");
                request.body(Body::empty())
            }
        }
        .unwrap();
        let (status, text) = self.send(request).await;
        self.check(&method, template, uri, status, &text, expect)
    }

    async fn send(&self, request: Request<Body>) -> (u16, Vec<u8>) {
        let response = self.app.clone().oneshot(request).await.expect("response");
        let status = response.status().as_u16();
        (status, response.into_body().collect().await.expect("body").to_bytes().to_vec())
    }

    fn check(&mut self, method: &Method, template: &str, uri: &str, status: u16, bytes: &[u8], expect: u16) -> Value {
        let label = format!("{method} {uri}");
        assert_eq!(status, expect, "{label}: {}", String::from_utf8_lossy(bytes));
        let operation = self.spec["paths"][template][method.as_str().to_lowercase()].clone();
        assert!(operation.is_object(), "{label}: the spec has no operation `{method} {template}`");
        let documented = &operation["responses"][status.to_string()];
        assert!(
            documented.is_object(),
            "{label}: the spec does not list status {status} ({})",
            String::from_utf8_lossy(bytes)
        );
        self.seen.insert((method.as_str().to_owned(), template.to_owned(), status));
        let parsed = serde_json::from_slice::<Value>(bytes).unwrap_or(Value::Null);
        if let Some(schema) = documented["content"]["application/json"]["schema"].as_object() {
            let key = format!("{method} {template} {status}");
            let validator = self.validators.entry(key).or_insert_with(|| {
                let mut root = Value::Object(schema.clone());
                root["components"] = self.spec["components"].clone();
                jsonschema::validator_for(&root).expect("the response schema compiles")
            });
            let errors: Vec<String> =
                validator.iter_errors(&parsed).map(|e| format!("{} at {}", e, e.instance_path())).collect();
            assert!(errors.is_empty(), "{label}: {status} body does not match the spec: {errors:?}\n{parsed}");
        } else if documented["content"]["application/json"].is_null() && parsed.is_object() && status < 300 {
            panic!("{label}: the spec lists status {status} without a body, but the answer has one: {parsed}");
        }
        parsed
    }

    async fn ok(&mut self, method: Method, template: &str, uri: &str, body: Option<Value>) -> Value {
        self.call(method, template, uri, body, 200).await
    }
}

async fn harness(model: &FakeModel) -> (Harness, PathBuf) {
    let root = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-stable-routes").expect("temp dir");
    let flows = root.join("flows");
    std::fs::create_dir_all(&flows).unwrap();
    std::fs::copy(repo_root().join("examples/hello.yaml"), flows.join("hello.yaml")).unwrap();
    std::fs::write(flows.join("approval.yaml"), APPROVAL).unwrap();
    let knowledge = root.join("knowledge.json");
    std::fs::write(
        &knowledge,
        json!({
            "embedders": { "e": { "type": "hash", "dimensions": 64 } },
            "stores": { "local": { "type": "memory" } },
            "datasets": [{ "id": "handbook", "store": "local", "embedder": "e" }]
        })
        .to_string(),
    )
    .unwrap();
    let options = ServiceOptions {
        plugins: common::no_plugins(),
        env_file: model.env(),
        allow_private_network: true,
        knowledge: Some(knowledge),
        workspace: Some(WorkspaceOptions { dir: root.join("workspace"), ..WorkspaceOptions::default() }),
        skills_dir: Some(root.join("skills")),
        learning_dir: Some(root.join("learning")),
        memory_dir: Some(root.join("memory")),
        ..ServiceOptions::default()
    };
    let files = discover(&flows).expect("discover");
    let hooks = graphrt_cli::webhooks::Webhooks::from_value(
        json!({ "hooks": { "hi": { "workflow": "hello", "inputs": { "name": "/name" } } } }),
        &[],
        false,
    )
    .unwrap();
    let state = build_state(&files, &options, Limits::default(), Some(API_KEY.to_owned()))
        .await
        .expect("state")
        .with_workspace_api(Some(graphrt_cli::args::WorkspaceApi::Key), 1 << 20)
        .expect("workspace api")
        .with_conversations(Some(
            graphrt_cli::conversations::Conversations::open(None, graphrt_cli::conversations::Limits::default())
                .expect("conversations"),
        ))
        .with_devices(
            Some(graphrt_cli::devices::Devices::open(None).expect("devices")),
            Some("https://agent.example.com".to_owned()),
        )
        .with_approvals(Some(graphrt_cli::approvals::Approvals { expire: false }))
        .with_webhooks(hooks)
        .expect("webhooks");
    let text = std::fs::read_to_string(repo_root().join("docs/schemas/serve-v1.openapi.json")).unwrap();
    let harness = Harness {
        app: router(Arc::new(state), 1 << 20),
        spec: serde_json::from_str(&text).unwrap(),
        seen: BTreeSet::new(),
        validators: BTreeMap::new(),
    };
    (harness, root)
}

/// Operations whose success the scenario cannot reach in process, and where it is checked instead.
fn covered_elsewhere(method: &str, template: &str) -> bool {
    // A verified user token and a served agent with long term memory (`serve_memory.rs`, `serve_user_auth.rs`).
    template.starts_with("/v1/me/memory/")
        // A note that waits for review (`serve_memory.rs`), the graph needs a model (`serve_memory.rs`).
        || template.ends_with("/approve") && method == "POST"
        || template.ends_with("/reject") && method == "POST"
        || template.ends_with("/graph")
        // The signed catalog is a local one in `serve_skill_catalog.rs`, and the real one in the live runs.
        || template == "/v1/skills/catalog/install"
        // A device token, not the API key (`serve_monitor.rs`).
        || template == "/v1/devices/me"
}

#[tokio::test]
async fn every_stable_route_answers_what_the_spec_says() {
    let model = FakeModel::start(&[DRAFTED, DRAFTED]);
    let (mut h, root) = harness(&model).await;
    const GET: Method = Method::GET;
    const POST: Method = Method::POST;
    const PUT: Method = Method::PUT;
    const PATCH: Method = Method::PATCH;
    const DELETE: Method = Method::DELETE;

    // ---- node catalog, validation, webhooks
    let nodes = h.ok(GET, "/v1/nodes", "/v1/nodes", None).await;
    assert!(nodes["nodes"].as_array().is_some_and(|nodes| !nodes.is_empty()));
    let valid = std::fs::read_to_string(repo_root().join("examples/hello.yaml")).unwrap();
    let verdict = h.ok(POST, "/v1/validate", "/v1/validate", Some(json!({ "document": valid }))).await;
    assert_eq!(verdict["valid"], true, "{verdict}");
    let verdict = h.ok(POST, "/v1/validate", "/v1/validate", Some(json!({ "document": "version: \"1\"" }))).await;
    assert_eq!(verdict["valid"], false);
    let hooks = h.ok(GET, "/v1/hooks", "/v1/hooks", None).await;
    assert_eq!(hooks["hooks"][0]["id"], "hi");
    let hook = h.call(POST, "/v1/hooks/{hook}", "/v1/hooks/hi", Some(json!({ "name": "Ada" })), 202).await;
    assert_eq!(hook["duplicate"], false);
    h.call(POST, "/v1/hooks/{hook}", "/v1/hooks/nope", Some(json!({})), 404).await;

    // ---- knowledge base
    let datasets = h.ok(GET, "/v1/knowledge/datasets", "/v1/knowledge/datasets", None).await;
    assert_eq!(datasets["datasets"][0]["id"], "handbook");
    let resources = h.ok(GET, "/v1/knowledge/resources", "/v1/knowledge/resources", None).await;
    assert_eq!(resources["embedders"], json!(["e"]));
    let created = json!({ "id": "faq", "name": "FAQ", "store": "local", "embedder": "e" });
    h.call(POST, "/v1/knowledge/datasets", "/v1/knowledge/datasets", Some(created.clone()), 201).await;
    h.call(POST, "/v1/knowledge/datasets", "/v1/knowledge/datasets", Some(created), 400).await;
    let add = json!({ "document_id": "refunds", "text": "Refunds are paid within 14 days.", "title": "Refunds", "metadata": { "team": "cs" } });
    let report = h
        .ok(
            POST,
            "/v1/knowledge/datasets/{dataset}/documents",
            "/v1/knowledge/datasets/faq/documents",
            Some(add.clone()),
        )
        .await;
    assert_eq!(report["report"]["stored"], 1);
    let again = h
        .ok(POST, "/v1/knowledge/datasets/{dataset}/documents", "/v1/knowledge/datasets/faq/documents", Some(add))
        .await;
    assert_eq!(again["report"]["skipped"], 1, "an unchanged document is not embedded again");
    h.call(
        POST,
        "/v1/knowledge/datasets/{dataset}/documents",
        "/v1/knowledge/datasets/nope/documents",
        Some(json!({ "document_id": "a", "text": "b" })),
        404,
    )
    .await;
    let listed = h
        .ok(GET, "/v1/knowledge/datasets/{dataset}/documents", "/v1/knowledge/datasets/faq/documents?limit=1", None)
        .await;
    assert_eq!(listed["documents"][0]["document_id"], "refunds");
    h.call(GET, "/v1/knowledge/datasets/{dataset}/documents", "/v1/knowledge/datasets/nope/documents", None, 404).await;
    let document = h
        .ok(
            GET,
            "/v1/knowledge/datasets/{dataset}/documents/{document}",
            "/v1/knowledge/datasets/faq/documents/refunds",
            None,
        )
        .await;
    assert_eq!(document["chunks"][0]["text"], "Refunds are paid within 14 days.");
    h.call(
        GET,
        "/v1/knowledge/datasets/{dataset}/documents/{document}",
        "/v1/knowledge/datasets/faq/documents/nope",
        None,
        404,
    )
    .await;
    let query = json!({ "query": "refunds", "datasets": ["faq"], "top_k": 3 });
    let hits = h.ok(POST, "/v1/knowledge/retrieve", "/v1/knowledge/retrieve", Some(query.clone())).await;
    assert_eq!(hits["hits"][0]["document_id"], "refunds");
    h.ok(
        PATCH,
        "/v1/knowledge/datasets/{dataset}/documents/{document}",
        "/v1/knowledge/datasets/faq/documents/refunds",
        Some(json!({ "enabled": false })),
    )
    .await;
    let hits = h.ok(POST, "/v1/knowledge/retrieve", "/v1/knowledge/retrieve", Some(query)).await;
    assert_eq!(hits["hits"], json!([]), "a disabled document is not returned");
    h.call(
        PATCH,
        "/v1/knowledge/datasets/{dataset}/documents/{document}",
        "/v1/knowledge/datasets/faq/documents/nope",
        Some(json!({ "enabled": true })),
        404,
    )
    .await;
    h.call(
        POST,
        "/v1/knowledge/retrieve",
        "/v1/knowledge/retrieve",
        Some(json!({ "query": "x", "datasets": [] })),
        400,
    )
    .await;
    h.call(
        POST,
        "/v1/knowledge/retrieve",
        "/v1/knowledge/retrieve",
        Some(json!({ "query": "x", "datasets": ["nope"] })),
        404,
    )
    .await;
    let put = |path: &str, text: &str, content_type: &str| {
        Request::builder()
            .method(PUT)
            .uri(path)
            .header("authorization", format!("Bearer {API_KEY}"))
            .header("content-type", content_type.to_owned())
            .body(Body::from(text.to_owned()))
            .unwrap()
    };
    let (status, bytes) = h
        .send(put(
            "/v1/knowledge/datasets/faq/documents/notes/file?name=notes.md&title=Notes",
            "# Notes\nShipping takes 3 days.",
            "text/markdown",
        ))
        .await;
    h.check(
        &PUT,
        "/v1/knowledge/datasets/{dataset}/documents/{document}/file",
        "/v1/knowledge/datasets/faq/documents/notes/file",
        status,
        &bytes,
        200,
    );
    let (status, bytes) =
        h.send(put("/v1/knowledge/datasets/faq/documents/bad/file?name=x.pdf", "not a pdf", "application/pdf")).await;
    h.check(
        &PUT,
        "/v1/knowledge/datasets/{dataset}/documents/{document}/file",
        "/v1/knowledge/datasets/faq/documents/bad/file",
        status,
        &bytes,
        400,
    );
    let deleted = h
        .ok(
            DELETE,
            "/v1/knowledge/datasets/{dataset}/documents/{document}",
            "/v1/knowledge/datasets/faq/documents/notes",
            None,
        )
        .await;
    assert_eq!(deleted["deleted_chunks"], 1);
    h.call(
        DELETE,
        "/v1/knowledge/datasets/{dataset}/documents/{document}",
        "/v1/knowledge/datasets/faq/documents/notes",
        None,
        404,
    )
    .await;
    h.call(DELETE, "/v1/knowledge/datasets/{dataset}", "/v1/knowledge/datasets/handbook", None, 409).await;
    h.ok(DELETE, "/v1/knowledge/datasets/{dataset}", "/v1/knowledge/datasets/faq", None).await;
    h.call(DELETE, "/v1/knowledge/datasets/{dataset}", "/v1/knowledge/datasets/faq", None, 404).await;

    // ---- workspace files
    let upload = |path: &str, bytes: &str| {
        Request::builder()
            .method(PUT)
            .uri(path)
            .header("authorization", format!("Bearer {API_KEY}"))
            .body(Body::from(bytes.to_owned()))
            .unwrap()
    };
    let (status, bytes) = h.send(upload("/v1/files/content?path=notes/a.txt", "hello")).await;
    let stored = h.check(&PUT, "/v1/files/content", "/v1/files/content?path=notes/a.txt", status, &bytes, 201);
    assert_eq!(stored["file"]["reference"], "workspace:notes/a.txt");
    let (status, bytes) = h.send(upload("/v1/files/content?path=notes/a.txt", "again")).await;
    h.check(&PUT, "/v1/files/content", "/v1/files/content?path=notes/a.txt", status, &bytes, 409);
    let (status, bytes) = h.send(upload("/v1/files/content?path=../x.txt", "no")).await;
    h.check(&PUT, "/v1/files/content", "/v1/files/content?path=../x.txt", status, &bytes, 400);
    let files = h.ok(GET, "/v1/files", "/v1/files?dir=notes", None).await;
    assert_eq!(files["files"][0]["path"], "notes/a.txt");
    let info = h.ok(GET, "/v1/files/info", "/v1/files/info?path=notes/a.txt", None).await;
    assert_eq!(info["size"], 5);
    h.call(GET, "/v1/files/info", "/v1/files/info?path=notes/none.txt", None, 404).await;
    let download = Request::builder()
        .uri("/v1/files/content?path=notes/a.txt")
        .header("authorization", format!("Bearer {API_KEY}"))
        .body(Body::empty())
        .unwrap();
    let (status, bytes) = h.send(download).await;
    assert_eq!(bytes, b"hello");
    h.check(&GET, "/v1/files/content", "/v1/files/content?path=notes/a.txt", status, &bytes, 200);
    h.call(GET, "/v1/files/content", "/v1/files/content?path=none.txt", None, 404).await;
    let (status, bytes) = h
        .send(
            Request::builder()
                .method(DELETE)
                .uri("/v1/files/content?path=notes/a.txt")
                .header("authorization", format!("Bearer {API_KEY}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    h.check(&DELETE, "/v1/files/content", "/v1/files/content?path=notes/a.txt", status, &bytes, 204);
    h.call(DELETE, "/v1/files/content", "/v1/files/content?path=notes/a.txt", None, 404).await;

    // ---- conversations
    let created = h
        .call(
            POST,
            "/v1/conversations",
            "/v1/conversations",
            Some(json!({ "workflow": "hello", "title": "Greetings" })),
            201,
        )
        .await;
    let id = created["id"].as_str().unwrap().to_owned();
    h.call(POST, "/v1/conversations", "/v1/conversations", Some(json!({ "workflow": "nope" })), 404).await;
    let listed = h.ok(GET, "/v1/conversations", "/v1/conversations?workflow=hello&limit=5", None).await;
    assert_eq!(listed["conversations"][0]["id"], id.as_str());
    let one = h.ok(GET, "/v1/conversations/{id}", &format!("/v1/conversations/{id}"), None).await;
    assert_eq!(one["messages"], json!([]));
    h.call(GET, "/v1/conversations/{id}", "/v1/conversations/nope", None, 404).await;
    h.call(DELETE, "/v1/conversations/{id}", &format!("/v1/conversations/{id}"), None, 204).await;
    h.call(DELETE, "/v1/conversations/{id}", &format!("/v1/conversations/{id}"), None, 404).await;

    // ---- devices
    let paired = h
        .call(POST, "/v1/devices", "/v1/devices", Some(json!({ "name": "phone", "scopes": ["runs:read"] })), 201)
        .await;
    assert!(paired["token"].as_str().is_some_and(|token| token.starts_with("grd1.")));
    h.call(POST, "/v1/devices", "/v1/devices", Some(json!({ "name": "" })), 400).await;
    let devices = h.ok(GET, "/v1/devices", "/v1/devices", None).await;
    assert!(devices["devices"][0].get("token").is_none(), "a listing never shows tokens");
    let device_id = paired["device"]["id"].as_str().unwrap().to_owned();
    h.call(DELETE, "/v1/devices/{id}", &format!("/v1/devices/{device_id}"), None, 204).await;
    h.call(DELETE, "/v1/devices/{id}", &format!("/v1/devices/{device_id}"), None, 404).await;

    // ---- approvals
    let started = h
        .call(
            POST,
            "/v1/workflows/{name}/runs",
            "/v1/workflows/approval/runs",
            Some(json!({ "inputs": { "amount": 5 }, "async": true })),
            202,
        )
        .await;
    let run = started["run_id"].as_str().unwrap().to_owned();
    let mut waiting = Value::Null;
    for _ in 0..50 {
        waiting = h.ok(GET, "/v1/approvals", "/v1/approvals?workflow=approval&limit=10", None).await;
        if waiting["approvals"].as_array().is_some_and(|a| !a.is_empty()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(waiting["approvals"][0]["run_id"], run.as_str(), "{waiting}");
    h.call(
        POST,
        "/v1/approvals/{run_id}",
        &format!("/v1/approvals/{run}"),
        Some(json!({ "inputs": { "nokey": { "action": "approve" } } })),
        400,
    )
    .await;
    h.call(
        POST,
        "/v1/approvals/{run_id}",
        &format!("/v1/approvals/{run}"),
        Some(json!({ "inputs": { "review": { "action": "approve" } } })),
        202,
    )
    .await;
    h.call(POST, "/v1/approvals/{run_id}", "/v1/approvals/run-unknown", Some(json!({ "inputs": {} })), 404).await;
    for _ in 0..50 {
        let record = h.ok(GET, "/v1/runs/{run_id}", &format!("/v1/runs/{run}"), None).await;
        if record["status"] == "succeeded" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    h.call(
        POST,
        "/v1/approvals/{run_id}",
        &format!("/v1/approvals/{run}"),
        Some(json!({ "inputs": { "review": { "action": "approve" } } })),
        409,
    )
    .await;

    // ---- memory (owner)
    let note = h
        .call(
            POST,
            "/v1/memory/{agent}/notes",
            "/v1/memory/support/notes",
            Some(json!({ "text": "likes tea", "user": "u1" })),
            201,
        )
        .await;
    let note_id = note["id"].as_str().unwrap().to_owned();
    h.call(POST, "/v1/memory/{agent}/notes", "/v1/memory/support/notes", Some(json!({ "text": "" })), 400).await;
    let notes = h.ok(GET, "/v1/memory/{agent}/notes", "/v1/memory/support/notes?user=u1&q=tea", None).await;
    assert_eq!(notes["notes"][0]["id"], note_id.as_str());
    h.call(GET, "/v1/memory/{agent}/notes", "/v1/memory/support/notes?status=zzz", None, 400).await;
    h.call(
        POST,
        "/v1/memory/{agent}/notes/{id}/approve",
        &format!("/v1/memory/support/notes/{note_id}/approve?user=u1"),
        None,
        400,
    )
    .await;
    h.call(
        POST,
        "/v1/memory/{agent}/notes/{id}/reject",
        &format!("/v1/memory/support/notes/{note_id}/reject?user=u1"),
        None,
        400,
    )
    .await;
    h.call(POST, "/v1/memory/{agent}/notes/{id}/approve", "/v1/memory/support/notes/m_none/approve?user=u1", None, 404)
        .await;
    let export = h.ok(GET, "/v1/memory/{agent}/users/{user}/export", "/v1/memory/support/users/u1/export", None).await;
    assert_eq!(export["notes"][0]["text"], "likes tea");
    let audit = h.ok(GET, "/v1/memory/{agent}/audit", "/v1/memory/support/audit?limit=5", None).await;
    assert!(!audit["entries"].as_array().unwrap().is_empty());
    h.call(DELETE, "/v1/memory/{agent}/notes/{id}", &format!("/v1/memory/support/notes/{note_id}?user=u1"), None, 200)
        .await;
    h.call(DELETE, "/v1/memory/{agent}/notes/{id}", &format!("/v1/memory/support/notes/{note_id}?user=u1"), None, 404)
        .await;
    h.call(
        POST,
        "/v1/memory/{agent}/notes",
        "/v1/memory/support/notes",
        Some(json!({ "text": "second", "user": "u1" })),
        201,
    )
    .await;
    let erased = h.ok(DELETE, "/v1/memory/{agent}/users/{user}", "/v1/memory/support/users/u1", None).await;
    assert_eq!(erased["notes"], 1);

    // ---- skills
    let skills = h.ok(GET, "/v1/skills", "/v1/skills", None).await;
    assert_eq!(skills["skills"], json!([]));
    let draft_request = json!({ "name": "greeter", "description": "Greets politely", "body": "# Greeter\nSay hello.", "requested_tools": ["files/read"] });
    let draft = h.ok(POST, "/v1/skills/drafts", "/v1/skills/drafts", Some(draft_request)).await;
    h.call(
        POST,
        "/v1/skills/drafts",
        "/v1/skills/drafts",
        Some(json!({ "name": "Bad Name", "description": "x", "body": "y" })),
        400,
    )
    .await;
    let install = json!({ "draft": draft, "grants": [{ "tool": "files/read", "mode": "ask" }] });
    let installed = h.call(POST, "/v1/skills", "/v1/skills", Some(install.clone()), 201).await;
    assert_eq!(installed["grants"], json!([{ "tool": "files/read", "mode": "ask" }]));
    h.call(POST, "/v1/skills", "/v1/skills", Some(install), 409).await;
    let skill = h.ok(GET, "/v1/skills/{name}", "/v1/skills/greeter", None).await;
    assert_eq!(skill["installed"], true);
    h.call(GET, "/v1/skills/{name}", "/v1/skills/nope", None, 404).await;
    let patched = h
        .ok(
            PATCH,
            "/v1/skills/{name}",
            "/v1/skills/greeter",
            Some(json!({ "enabled": false, "grants": [{ "tool": "files/read", "mode": "allow" }] })),
        )
        .await;
    assert_eq!(patched["enabled"], false);
    h.call(PATCH, "/v1/skills/{name}", "/v1/skills/greeter", Some(json!({})), 400).await;
    h.call(
        PATCH,
        "/v1/skills/{name}",
        "/v1/skills/greeter",
        Some(json!({ "grants": [{ "tool": "files/write" }] })),
        400,
    )
    .await;
    h.call(PATCH, "/v1/skills/{name}", "/v1/skills/nope", Some(json!({ "enabled": true })), 404).await;
    let drafted = h
        .ok(
            POST,
            "/v1/skills/drafts/model",
            "/v1/skills/drafts/model",
            Some(json!({ "model": "openai/gpt-test", "describe": "refund checks", "tools": ["orders/lookup"] })),
        )
        .await;
    assert_eq!(drafted["name"], "refund-check");
    h.call(
        POST,
        "/v1/skills/drafts/model",
        "/v1/skills/drafts/model",
        Some(json!({ "model": "openai/gpt-test" })),
        400,
    )
    .await;
    h.call(DELETE, "/v1/skills/{name}", "/v1/skills/greeter", None, 204).await;
    h.call(DELETE, "/v1/skills/{name}", "/v1/skills/greeter", None, 404).await;

    // ---- self learning
    let lesson = h
        .call(
            POST,
            "/v1/learning/{agent}/lessons",
            "/v1/learning/support-bot/lessons",
            Some(json!({ "text": "Answer in Indonesian.", "kind": "preference" })),
            201,
        )
        .await;
    let lesson_id = lesson["id"].as_str().unwrap().to_owned();
    assert_eq!(lesson["status"], "approved");
    assert_eq!(lesson["trust"], "owner");
    h.call(POST, "/v1/learning/{agent}/lessons", "/v1/learning/support-bot/lessons", Some(json!({ "text": "" })), 400)
        .await;
    let listed =
        h.ok(GET, "/v1/learning/{agent}/lessons", "/v1/learning/support-bot/lessons?status=approved", None).await;
    assert_eq!(listed["lessons"][0]["id"], lesson_id.as_str());
    h.call(GET, "/v1/learning/{agent}/lessons", "/v1/learning/support-bot/lessons?status=zzz", None, 400).await;
    let edited = h
        .ok(
            PATCH,
            "/v1/learning/{agent}/lessons/{id}",
            &format!("/v1/learning/support-bot/lessons/{lesson_id}"),
            Some(json!({ "text": "Answer in Indonesian, politely." })),
        )
        .await;
    assert_eq!(edited["text"], "Answer in Indonesian, politely.");
    h.call(
        PATCH,
        "/v1/learning/{agent}/lessons/{id}",
        &format!("/v1/learning/support-bot/lessons/{lesson_id}"),
        Some(json!({ "decision": "retire", "text": "x" })),
        400,
    )
    .await;
    h.call(
        PATCH,
        "/v1/learning/{agent}/lessons/{id}",
        "/v1/learning/support-bot/lessons/nope",
        Some(json!({ "decision": "approve" })),
        404,
    )
    .await;
    let policy = h
        .ok(
            PATCH,
            "/v1/learning/{agent}/policy",
            "/v1/learning/support-bot/policy",
            Some(json!({ "auto_approve_user_feedback": true })),
        )
        .await;
    assert_eq!(policy["auto_approve_user_feedback"], true);
    let policy = h.ok(GET, "/v1/learning/{agent}/policy", "/v1/learning/support-bot/policy", None).await;
    assert_eq!(policy["auto_approve_user_feedback"], true);
    let distilled =
        h.ok(POST, "/v1/learning/{agent}/distill", "/v1/learning/support-bot/distill", Some(json!({}))).await;
    assert_eq!(distilled["observations"], 0);
    h.call(
        POST,
        "/v1/learning/{agent}/distill",
        "/v1/learning/support-bot/distill",
        Some(json!({ "model": "nope/x" })),
        400,
    )
    .await;
    let needed = h
        .ok(
            POST,
            "/v1/learning/{agent}/skill-draft",
            "/v1/learning/support-bot/skill-draft",
            Some(json!({ "model": "openai/gpt-test" })),
        )
        .await;
    assert_eq!(needed, json!({ "draft": null, "needed": 3 }), "fewer than three lessons: no model is called");
    h.call(POST, "/v1/learning/{agent}/forget", "/v1/learning/support-bot/forget", Some(json!({ "user": "u1" })), 200)
        .await;
    h.call(POST, "/v1/learning/{agent}/forget", "/v1/learning/support-bot/forget", Some(json!({})), 400).await;
    let audit = h.ok(GET, "/v1/learning/{agent}/audit", "/v1/learning/support-bot/audit", None).await;
    let actions: Vec<&str> = audit["entries"].as_array().unwrap().iter().filter_map(|e| e["action"].as_str()).collect();
    assert!(actions.contains(&"add") && actions.contains(&"edit") && actions.contains(&"policy"), "{actions:?}");
    h.call(
        DELETE,
        "/v1/learning/{agent}/lessons/{id}",
        &format!("/v1/learning/support-bot/lessons/{lesson_id}"),
        None,
        204,
    )
    .await;
    h.call(
        DELETE,
        "/v1/learning/{agent}/lessons/{id}",
        &format!("/v1/learning/support-bot/lessons/{lesson_id}"),
        None,
        404,
    )
    .await;

    // ---- what only a user token or a device token reaches is called with the API key: refused
    h.call(GET, "/v1/me/memory/{agent}", "/v1/me/memory/support", None, 403).await;
    h.call(DELETE, "/v1/me/memory/{agent}", "/v1/me/memory/support", None, 403).await;
    h.call(DELETE, "/v1/me/memory/{agent}/{id}", "/v1/me/memory/support/m_1", None, 403).await;
    h.call(GET, "/v1/devices/me", "/v1/devices/me", None, 400).await;
    h.call(DELETE, "/v1/devices/me", "/v1/devices/me", None, 400).await;
    h.call(POST, "/v1/skills/catalog/install", "/v1/skills/catalog/install", Some(json!({})), 422).await;
    h.ok(GET, "/v1/memory/{agent}/graph", "/v1/memory/support/graph", None).await;

    // ---- every operation of the new surface was reached, and its success was seen
    let in_scope = |path: &str| {
        !(path == "/healthz"
            || path == "/readyz"
            || path == "/v1/workflows"
            || path.starts_with("/v1/runs")
            || path.starts_with("/v1/workflows/"))
    };
    let mut missed = Vec::new();
    for (path, item) in h.spec["paths"].as_object().unwrap() {
        if !in_scope(path) {
            continue;
        }
        for method in item.as_object().unwrap().keys() {
            let method = method.to_uppercase();
            let statuses: Vec<u16> =
                h.seen.iter().filter(|(m, p, _)| *m == method && p == path).map(|(_, _, s)| *s).collect();
            if statuses.is_empty() {
                missed.push(format!("{method} {path}: never called"));
            } else if !statuses.iter().any(|status| *status < 300) && !covered_elsewhere(&method, path) {
                missed.push(format!("{method} {path}: only {statuses:?} seen, no success"));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&root);
    assert!(missed.is_empty(), "operations of the spec that this scenario does not prove:\n{}", missed.join("\n"));
}
