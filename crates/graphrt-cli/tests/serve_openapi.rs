//! `docs/schemas/serve-v1.openapi.json` against the router of `graphrt serve`:
//! the spec lists exactly the stable routes the router has (health checks,
//! workflows, runs, and the routes of the knowledge base, workspace files,
//! conversations, devices, approvals, webhooks, node catalog, memory, skills and
//! self learning), and every operation it lists is served. What each route
//! answers is checked against the spec by `serve_stable_routes.rs`.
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

/// Whether `path` belongs to the stable surface the spec freezes. What stays preview:
/// `/v1/knowledge/sources`, `/v1/push*`, `/v1/channels*`, `/v1/chat/*`, `/v1/monitor/*`
/// and the pages (`/chat`, `/monitor`), the console, and the gateway routes.
fn is_frozen(path: &str) -> bool {
    matches!(path, "/healthz" | "/readyz" | "/v1/workflows" | "/v1/workflows/{name}/runs")
        || path.starts_with("/v1/runs")
        || matches!(path, "/v1/nodes" | "/v1/validate" | "/v1/hooks" | "/v1/hooks/{hook}")
        || matches!(path, "/v1/knowledge/resources" | "/v1/knowledge/retrieve")
        || path.starts_with("/v1/knowledge/datasets")
        || path.starts_with("/v1/files")
        || path.starts_with("/v1/conversations")
        || path.starts_with("/v1/devices")
        || path.starts_with("/v1/approvals")
        || path.starts_with("/v1/memory/")
        || path.starts_with("/v1/me/memory/")
        || path.starts_with("/v1/skills")
        || path.starts_with("/v1/learning/")
}

/// The sources that declare routes of the stable surface.
const ROUTER_SOURCES: &[&str] = &[
    "crates/graphrt-cli/src/serve/router.rs",
    "crates/graphrt-cli/src/serve/files_api.rs",
    "crates/graphrt-cli/src/conversations/api.rs",
    "crates/graphrt-cli/src/devices/api.rs",
    "crates/graphrt-cli/src/approvals.rs",
    "crates/graphrt-cli/src/memory_api.rs",
];

/// `(METHOD, path)` of every frozen route the router source declares, read from
/// `.route("<path>", get(..).post(..))` calls (every cargo feature at once).
fn router_operations() -> BTreeSet<(String, String)> {
    let mut operations = BTreeSet::new();
    for file in ROUTER_SOURCES {
        let source = std::fs::read_to_string(repo_root().join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        collect_routes(&source, &mut operations);
    }
    operations
}

fn collect_routes(source: &str, operations: &mut BTreeSet<(String, String)>) {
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
}

#[test]
fn the_spec_lists_exactly_the_stable_routes_of_the_router() {
    let spec = spec();
    assert_eq!(spec["openapi"], "3.1.0");
    let listed = spec_operations(&spec);
    assert!(listed.iter().all(|(_, path)| is_frozen(path)), "the spec covers only the frozen surface: {listed:?}");
    // `drafts` is also a valid skill name: the router sends the other methods of
    // `/v1/skills/drafts` to the skill of that name, which is `/v1/skills/{name}`.
    let routed: BTreeSet<_> = router_operations()
        .into_iter()
        .filter(|(method, path)| !(path == "/v1/skills/drafts" && method != "POST"))
        .collect();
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

/// Whether this build of the test has the cargo feature a route needs.
fn compiled(path: &str) -> bool {
    if path.ends_with("/graph") {
        return cfg!(feature = "memory-graph");
    }
    if path.ends_with("/feedback") {
        return cfg!(feature = "scores");
    }
    let needs = [
        ("/v1/knowledge", cfg!(feature = "rag")),
        ("/v1/files", cfg!(feature = "files")),
        ("/v1/conversations", cfg!(feature = "conversations")),
        ("/v1/devices", cfg!(feature = "devices")),
        ("/v1/approvals", cfg!(feature = "approvals")),
        ("/v1/memory/", cfg!(feature = "memory")),
        ("/v1/me/memory/", cfg!(feature = "memory")),
        ("/v1/skills", cfg!(feature = "skills")),
        ("/v1/learning/", cfg!(feature = "learning")),
        ("/v1/runs/{run_id}/scores", cfg!(feature = "scores")),
    ];
    needs.iter().find(|(prefix, _)| path.starts_with(prefix)).is_none_or(|(_, on)| *on)
}

/// A server with every option that adds a stable route.
async fn full_server(root: &std::path::Path) -> axum::Router {
    let files = discover(&repo_root().join("examples/hello.yaml")).expect("discover");
    let knowledge = root.join("knowledge.json");
    std::fs::write(
        &knowledge,
        serde_json::json!({
            "embedders": { "e": { "type": "hash", "dimensions": 64 } },
            "stores": { "local": { "type": "memory" } },
            "datasets": [{ "id": "handbook", "store": "local", "embedder": "e" }]
        })
        .to_string(),
    )
    .expect("knowledge config");
    let mut options = ServiceOptions {
        plugins: graphrt_cli::extensions::PluginOptions { no_default: true, ..Default::default() },
        knowledge: Some(knowledge),
        skills_dir: Some(root.join("skills")),
        learning_dir: Some(root.join("learning")),
        ..ServiceOptions::default()
    };
    #[cfg(feature = "files")]
    {
        options.workspace = Some(graphrt_cli::setup::WorkspaceOptions {
            dir: root.join("workspace"),
            ..graphrt_cli::setup::WorkspaceOptions::default()
        });
    }
    #[cfg(feature = "memory")]
    {
        options.memory_dir = Some(root.join("memory"));
    }
    let state = build_state(&files, &options, Limits::default(), Some(API_KEY.to_owned())).await.expect("state");
    #[cfg(feature = "files")]
    let state = state.with_workspace_api(Some(graphrt_cli::args::WorkspaceApi::Key), 1 << 20).expect("workspace api");
    #[cfg(feature = "conversations")]
    let state = state.with_conversations(Some(
        graphrt_cli::conversations::Conversations::open(None, graphrt_cli::conversations::Limits::default())
            .expect("conversations"),
    ));
    #[cfg(feature = "devices")]
    let state = state.with_devices(Some(graphrt_cli::devices::Devices::open(None).expect("devices")), None);
    #[cfg(feature = "approvals")]
    let state = state.with_approvals(Some(graphrt_cli::approvals::Approvals { expire: false }));
    let hooks = graphrt_cli::webhooks::Webhooks::from_value(
        serde_json::json!({ "hooks": { "hi": { "workflow": "hello", "inputs": { "name": "/name" } } } }),
        &[],
        false,
    )
    .expect("hooks");
    let state = state.with_webhooks(hooks).expect("webhooks");
    router(std::sync::Arc::new(state), 1 << 20)
}

/// Every operation of the spec reaches a handler of a real server: no `405`,
/// and a `404` only as a handler's JSON answer (an unknown run, an unknown dataset),
/// never the router's empty one for a path it does not have.
#[tokio::test]
async fn every_operation_in_the_spec_is_served() {
    let root = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-openapi").expect("temp dir");
    let app = full_server(&root).await;
    for (method, path) in spec_operations(&spec()) {
        if !compiled(&path) {
            continue;
        }
        let uri = path
            .replace("{name}", "hello")
            .replace("{run_id}", "run-unknown")
            .replace("{dataset}", "handbook")
            .replace("{document}", "doc-unknown")
            .replace("{hook}", "hi")
            .replace("{agent}", "support")
            .replace("{user}", "u1")
            .replace("{id}", "unknown-id");
        let body = if matches!(method.as_str(), "POST" | "PATCH" | "PUT") { Body::from("{}") } else { Body::empty() };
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
    let _ = std::fs::remove_dir_all(&root);
}

/// Every error response of the spec is the one JSON envelope: `{error, type, status}`.
#[test]
#[cfg(feature = "json-errors")]
fn every_error_response_is_the_json_envelope() {
    let spec = spec();
    let error = &spec["components"]["schemas"]["Error"];
    assert_eq!(error["required"], serde_json::json!(["error", "type", "status"]));
    for (path, item) in spec["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            for (status, response) in operation["responses"].as_object().unwrap() {
                if status.parse::<u16>().unwrap() < 400 || path == "/healthz" || path == "/readyz" {
                    continue;
                }
                let content =
                    response["content"].as_object().unwrap_or_else(|| panic!("{method} {path} {status}: no body"));
                assert_eq!(content.keys().collect::<Vec<_>>(), ["application/json"], "{method} {path} {status}");
                assert_eq!(
                    content["application/json"]["schema"]["$ref"], "#/components/schemas/Error",
                    "{method} {path} {status}"
                );
            }
        }
    }
}
