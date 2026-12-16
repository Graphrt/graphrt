//! Every error of `graphrt serve` is JSON with one envelope, `{"error", "type", "status"}`,
//! whichever layer refused the request: a handler, an extractor (bad body, wrong content type),
//! the router (unknown path, wrong method) or the body limit. One test per status code.
#![cfg(all(feature = "json-errors", feature = "rag", feature = "devices", feature = "memory"))]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod common;

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use graphrt_cli::serve::{build_state, discover, router};
use graphrt_cli::setup::ServiceOptions;
use graphrt_core::engine::Limits;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const API_KEY: &str = "envelope-key";

struct Server {
    app: axum::Router,
    root: std::path::PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

async fn server() -> Server {
    let root = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-envelope").expect("temp dir");
    let hello = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/hello.yaml");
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
        knowledge: Some(knowledge),
        memory_dir: Some(root.join("memory")),
        ..ServiceOptions::default()
    };
    let files = discover(&hello).expect("discover");
    let state = build_state(&files, &options, Limits::default(), Some(API_KEY.to_owned())).await.expect("state");
    // A small body limit, so a `413` is cheap to provoke.
    Server { app: router(Arc::new(state), 2048), root }
}

/// Sends a request and checks the envelope: JSON, `status` and `type` as expected.
#[allow(clippy::too_many_arguments)]
async fn expect(
    server: &Server,
    method: &str,
    uri: &str,
    key: bool,
    content_type: Option<&str>,
    body: String,
    status: StatusCode,
    kind: &str,
) -> Value {
    let mut request = Request::builder().method(method).uri(uri);
    if key {
        request = request.header("authorization", format!("Bearer {API_KEY}"));
    }
    if let Some(content_type) = content_type {
        request = request.header("content-type", content_type);
    }
    let response = server.app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
    assert_eq!(response.status(), status, "{method} {uri}");
    let content_type =
        response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    assert!(content_type.starts_with("application/json"), "{method} {uri}: content-type `{content_type}`");
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let envelope: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{method} {uri}: not JSON ({e})"));
    assert!(envelope["error"].as_str().is_some_and(|m| !m.is_empty()), "{method} {uri}: {envelope}");
    assert_eq!(envelope["status"], status.as_u16(), "{envelope}");
    assert_eq!(envelope["type"], kind, "{envelope}");
    envelope
}

const JSON: Option<&str> = Some("application/json");

#[tokio::test]
async fn status_400_a_body_that_is_not_json() {
    let s = server().await;
    let e = expect(
        &s,
        "POST",
        "/v1/knowledge/retrieve",
        true,
        JSON,
        "{bad".into(),
        StatusCode::BAD_REQUEST,
        "invalid_request",
    )
    .await;
    assert!(e["error"].as_str().unwrap().contains("JSON"), "{e}");
    expect(
        &s,
        "GET",
        "/v1/knowledge/datasets/handbook/documents?limit=abc",
        true,
        None,
        String::new(),
        StatusCode::BAD_REQUEST,
        "invalid_request",
    )
    .await;
}

#[tokio::test]
async fn status_401_no_or_a_wrong_key() {
    let s = server().await;
    expect(&s, "GET", "/v1/nodes", false, None, String::new(), StatusCode::UNAUTHORIZED, "unauthorized").await;
}

#[tokio::test]
async fn status_403_the_key_where_a_user_token_is_needed() {
    let s = server().await;
    expect(&s, "GET", "/v1/me/memory/support", true, None, String::new(), StatusCode::FORBIDDEN, "forbidden").await;
}

#[tokio::test]
async fn status_404_an_unknown_path_and_an_unknown_thing() {
    let s = server().await;
    // The router's own answer is empty: it is wrapped.
    expect(&s, "GET", "/v1/nothing-here", true, None, String::new(), StatusCode::NOT_FOUND, "not_found").await;
    expect(
        &s,
        "GET",
        "/v1/knowledge/datasets/nope/documents",
        true,
        None,
        String::new(),
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
}

#[tokio::test]
async fn status_405_a_method_the_route_does_not_have() {
    let s = server().await;
    expect(&s, "DELETE", "/v1/nodes", true, None, String::new(), StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed")
        .await;
}

#[tokio::test]
async fn status_409_a_dataset_of_the_config_cannot_be_deleted() {
    let s = server().await;
    expect(
        &s,
        "DELETE",
        "/v1/knowledge/datasets/handbook",
        true,
        None,
        String::new(),
        StatusCode::CONFLICT,
        "conflict",
    )
    .await;
}

#[tokio::test]
async fn status_413_a_body_over_the_limit() {
    let s = server().await;
    let body = json!({ "document_id": "a", "text": "x".repeat(4096) }).to_string();
    expect(
        &s,
        "POST",
        "/v1/knowledge/datasets/handbook/documents",
        true,
        JSON,
        body,
        StatusCode::PAYLOAD_TOO_LARGE,
        "payload_too_large",
    )
    .await;
}

#[tokio::test]
async fn status_415_a_body_without_the_json_content_type() {
    let s = server().await;
    expect(
        &s,
        "POST",
        "/v1/knowledge/retrieve",
        true,
        Some("text/plain"),
        "{}".into(),
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "unsupported_media_type",
    )
    .await;
}

#[tokio::test]
async fn status_422_a_field_missing_or_of_the_wrong_type() {
    let s = server().await;
    let e = expect(
        &s,
        "POST",
        "/v1/knowledge/retrieve",
        true,
        JSON,
        json!({ "query": 1 }).to_string(),
        StatusCode::UNPROCESSABLE_ENTITY,
        "unprocessable_entity",
    )
    .await;
    assert!(e["error"].as_str().unwrap().contains("query"), "{e}");
}

#[tokio::test]
async fn a_handler_that_names_a_kind_keeps_it() {
    let s = server().await;
    // `unknown dataset` carries `x-graphrt-error-kind: not_found` from the knowledge base.
    let e = expect(
        &s,
        "POST",
        "/v1/knowledge/retrieve",
        true,
        JSON,
        json!({ "query": "x", "datasets": ["nope"] }).to_string(),
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    assert!(e["error"].as_str().unwrap().contains("nope"), "{e}");
}

#[tokio::test]
async fn the_probes_keep_their_plain_answers() {
    let s = server().await;
    let response = s.app.clone().oneshot(Request::get("/readyz").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&bytes[..], b"ready");
}
