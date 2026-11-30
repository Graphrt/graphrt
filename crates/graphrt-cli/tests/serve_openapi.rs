//! `docs/schemas/serve-v1.openapi.json` against the router of `graphrt serve`:
//! the spec lists exactly the stable routes the router has (health checks,
//! workflows, runs), and every operation it lists is served.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::PathBuf;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use graphrt_cli::serve::{build_state, discover, router};
use graphrt_cli::setup::ServiceOptions;
use graphrt_core::engine::Limits;
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

const API_KEY: &str = "openapi-test-key";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn spec() -> Value {
    let text = std::fs::read_to_string(repo_root().join("docs/schemas/serve-v1.openapi.json")).expect("spec file");
    serde_json::from_str(&text).expect("spec is JSON")
}

/// `(METHOD, path)` of every operation in the spec.
fn spec_operations(spec: &Value) -> BTreeSet<(String, String)> {
    let mut operations = BTreeSet::new();
    for (path, item) in spec["paths"].as_object().expect("paths") {
        for method in item.as_object().expect("path item").keys() {
            operations.insert((method.to_uppercase(), path.clone()));
        }
    }
    operations
}

/// Whether `path` belongs to the stable surface the spec freezes.
fn is_frozen(path: &str) -> bool {
    matches!(path, "/healthz" | "/readyz" | "/v1/workflows" | "/v1/workflows/{name}/runs")
        || path.starts_with("/v1/runs")
}

/// `(METHOD, path)` of every frozen route the router source declares, read from
/// `.route("<path>", get(..).post(..))` calls (every cargo feature at once).
fn router_operations() -> BTreeSet<(String, String)> {
    let source = std::fs::read_to_string(repo_root().join("crates/graphrt-cli/src/serve/router.rs")).expect("router");
    let mut operations = BTreeSet::new();
    for chunk in source.split(".route(").skip(1) {
        let Some(rest) = chunk.trim_start().strip_prefix('"') else { continue };
        let Some((path, handlers)) = rest.split_once('"') else { continue };
        if !is_frozen(path) {
            continue;
        }
        // The handlers of this route end where the statement or the next route starts.
        let handlers = handlers.split(';').next().unwrap_or_default();
        let mut found = false;
        for method in ["get", "post", "delete", "patch", "put"] {
            let pattern = format!("{method}(");
            // `get(` itself, not the end of `forget(` or `k::get_x(`'s prefix.
            let called = handlers.match_indices(&pattern).any(|(at, _)| {
                at.checked_sub(1)
                    .and_then(|before| handlers.as_bytes().get(before))
                    .is_none_or(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_')
            });
            if called {
                operations.insert((method.to_uppercase(), path.to_owned()));
                found = true;
            }
        }
        assert!(found, "route `{path}`: no handler method found in `{handlers}`");
    }
    operations
}

#[test]
fn the_spec_lists_exactly_the_stable_routes_of_the_router() {
    let spec = spec();
    assert_eq!(spec["openapi"], "3.1.0");
    let listed = spec_operations(&spec);
    assert!(listed.iter().all(|(_, path)| is_frozen(path)), "the spec covers only the frozen surface: {listed:?}");
    let routed = router_operations();
    let missing_from_spec: Vec<_> = routed.difference(&listed).collect();
    let not_routed: Vec<_> = listed.difference(&routed).collect();
    assert!(missing_from_spec.is_empty(), "routes without an entry in serve-v1.openapi.json: {missing_from_spec:?}");
    assert!(not_routed.is_empty(), "spec operations the router does not declare: {not_routed:?}");
}

#[test]
fn every_operation_has_an_id_and_its_references_resolve() {
    let spec = spec();
    let mut ids = BTreeSet::new();
    for (path, item) in spec["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            let id = operation["operationId"].as_str().unwrap_or_else(|| panic!("{method} {path}: no operationId"));
            assert!(ids.insert(id.to_owned()), "operationId `{id}` twice");
            assert!(operation["responses"].as_object().is_some_and(|r| !r.is_empty()), "{method} {path}: responses");
        }
    }
    let text = spec.to_string();
    for reference in text.split("\"$ref\":\"#/components/schemas/").skip(1) {
        let name = reference.split('"').next().unwrap();
        assert!(spec["components"]["schemas"].get(name).is_some(), "unresolved schema `{name}`");
    }
}

/// Every operation of the spec reaches a handler of a real server: no `405`,
/// and a `404` only as a handler's JSON answer (an unknown run), never the
/// router's empty one for a path it does not have.
#[tokio::test]
async fn every_operation_in_the_spec_is_served() {
    let files = discover(&repo_root().join("examples/hello.yaml")).expect("discover");
    let options = ServiceOptions {
        plugins: graphrt_cli::extensions::PluginOptions { no_default: true, ..Default::default() },
        ..ServiceOptions::default()
    };
    let state = build_state(&files, &options, Limits::default(), Some(API_KEY.to_owned())).await.expect("state");
    let app = router(std::sync::Arc::new(state), 1 << 20);
    for (method, path) in spec_operations(&spec()) {
        let uri = path.replace("{name}", "hello").replace("{run_id}", "run-unknown");
        let body = if method == "POST" { Body::from("{}") } else { Body::empty() };
        let request = Request::builder()
            .method(method.as_str())
            .uri(&uri)
            .header("authorization", format!("Bearer {API_KEY}"))
            .header("content-type", "application/json")
            .body(body)
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes);
        assert_ne!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {uri}");
        if status == StatusCode::NOT_FOUND {
            assert!(text.contains("\"error\""), "{method} {uri}: the router has no such route ({text})");
        }
    }
}
