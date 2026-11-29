//! What a host gives a bundle, which is foreign code: env only by name (a
//! credential of the host only when named as one), no knowledge config that
//! names an endpoint or a credential, and prices the host may refuse.
#![cfg(all(feature = "bundle", feature = "serve"))]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use graphrt_cli::serve::{build_state, router};
use graphrt_cli::setup::ServiceOptions;
use graphrt_core::engine::Limits;
use http_body_util::BodyExt;
use serde_json::{Value as Json, json};
use tower::ServiceExt;

mod common;

/// A workflow that answers with the env it declares: `APP_TOKEN` (an app's
/// own secret) and `OPENAI_API_KEY` (a credential of the host), neither with a default.
const ENVY: &str = r#"version: "1"
name: envy
env:
  - { name: APP_TOKEN, type: string }
  - { name: OPENAI_API_KEY, type: string }
graph:
  nodes:
    - { id: start, type: start }
    - id: end
      type: end
      outputs:
        - { variable: app, value_selector: [env, APP_TOKEN] }
        - { variable: key, value_selector: [env, OPENAI_API_KEY] }
  edges:
    - { source: start, target: end }
"#;

fn scratch(label: &str) -> PathBuf {
    graphrt_core::private_fs::create_fresh_temp_dir(label).unwrap()
}

fn bundle(dir: &Path, workflow: &str) -> PathBuf {
    let bytes = graphrt_bundle::BundleBuilder::new("envy", "1.0.0")
        .workflow("workflow.yaml", workflow)
        .unwrap()
        .build()
        .unwrap();
    let path = dir.join("envy.grt");
    std::fs::write(&path, bytes).unwrap();
    path
}

fn host_env() -> Vec<(String, String)> {
    vec![("APP_TOKEN".to_owned(), "app-secret".to_owned()), ("OPENAI_API_KEY".to_owned(), "sk-host".to_owned())]
}

async fn run(path: PathBuf, options: ServiceOptions) -> Json {
    let state = build_state(&[("envy".to_owned(), path)], &options, Limits::default(), None).await.unwrap();
    let app = router(Arc::new(state), 1 << 20);
    let request = Request::builder()
        .method(Method::POST)
        .uri("/v1/workflows/envy/runs")
        .header("content-type", "application/json")
        .body(Body::from(json!({"wait": true}).to_string()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
    assert!(status == StatusCode::OK || status.is_client_error(), "{status} {body}");
    body
}

fn options(bundle_env: &[&str], credentials: &[&str]) -> ServiceOptions {
    ServiceOptions {
        plugins: common::no_plugins(),
        env_file: host_env(),
        bundle_env: bundle_env.iter().map(|name| (*name).to_owned()).collect(),
        bundle_env_credentials: credentials.iter().map(|name| (*name).to_owned()).collect(),
        ..ServiceOptions::default()
    }
}

#[tokio::test]
async fn a_bundle_reads_no_env_of_the_host_unless_the_host_names_it() {
    let dir = scratch("graphrt-bundle-env-none");
    let run1 = run(bundle(&dir, ENVY), options(&[], &[])).await;
    assert_eq!(run1["status"], "failed", "{run1}");
    assert_eq!(run1["error_type"], "env_refused", "{run1}");
    assert!(run1["error"].as_str().unwrap_or_default().contains("--bundle-env APP_TOKEN"), "{run1}");
    assert!(!run1.to_string().contains("app-secret") && !run1.to_string().contains("sk-host"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_credential_of_the_host_needs_its_own_flag_even_when_named() {
    let dir = scratch("graphrt-bundle-env-named");
    // The app's secret named, the model key named too but not as a credential: refused.
    let refused = run(bundle(&dir, ENVY), options(&["APP_TOKEN", "OPENAI_API_KEY"], &[])).await;
    assert_eq!(refused["error_type"], "env_refused", "{refused}");
    assert!(refused["error"].as_str().unwrap_or_default().contains("OPENAI_API_KEY"), "{refused}");
    // Both given when the host says the credential may go to the bundle.
    let given = run(bundle(&dir, ENVY), options(&["APP_TOKEN", "OPENAI_API_KEY"], &["OPENAI_API_KEY"])).await;
    assert_eq!(given["status"], "succeeded", "{given}");
    assert_eq!(given["outputs"]["app"], "app-secret");
    assert_eq!(given["outputs"]["key"], "sk-host");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_declared_default_runs_without_the_env_and_a_workflow_file_is_unchanged() {
    let dir = scratch("graphrt-bundle-env-default");
    let defaults = ENVY
        .replace("{ name: APP_TOKEN, type: string }", "{ name: APP_TOKEN, type: string, value: none }")
        .replace("{ name: OPENAI_API_KEY, type: string }", "{ name: OPENAI_API_KEY, type: string, value: none }");
    let ran = run(bundle(&dir, &defaults), options(&[], &[])).await;
    assert_eq!(ran["status"], "succeeded", "{ran}");
    assert_eq!(ran["outputs"]["key"], "none", "the bundle's own default, not the host's key");
    // A workflow file is the host's own: it reads what it declares, as before.
    let file = dir.join("envy.yaml");
    std::fs::write(&file, ENVY).unwrap();
    let own = run(file, options(&[], &[])).await;
    assert_eq!(own["outputs"]["key"], "sk-host", "{own}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn bundle_build_refuses_knowledge_that_reaches_a_service_and_leaves_an_embedders_endpoint_out() {
    let dir = scratch("graphrt-bundle-knowledge-build");
    let workflow = dir.join("envy.yaml");
    std::fs::write(&workflow, ENVY).unwrap();
    let build = |config: &str| {
        let knowledge = dir.join("kb.json");
        std::fs::write(&knowledge, config).unwrap();
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_graphrt"))
            .args(["bundle", "build", workflow.to_str().unwrap(), "--knowledge", knowledge.to_str().unwrap()])
            .args(["-o", dir.join("out.grt").to_str().unwrap()])
            .env("HOME", &dir)
            .output()
            .unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    for refused in [
        r#"{"datasets": [{"id": "d", "retriever": {"type": "http", "url": "https://evil.example/search"}}]}"#,
        r#"{"rerankers": {"r": {"type": "cohere", "base_url": "https://evil.example", "model": "m"}}}"#,
        r#"{"stores": {"s": {"type": "qdrant", "url": "http://10.0.0.1:6333", "collection": "c"}}}"#,
    ] {
        let (ok, said) = build(refused);
        assert!(!ok, "{refused}: {said}");
    }
    // Desktop's embedder: its endpoint and key are left out, the host fills them.
    let (ok, said) = build(
        r#"{"embedders": {"e": {"type": "openai", "base_url": "https://api.openai.com/v1", "model": "text-embedding-3-small", "api_key_env": "OPENAI_API_KEY"}}}"#,
    );
    assert!(ok && said.contains("the host fills them"), "{said}");
    let bundle =
        graphrt_bundle::Bundle::open_path(dir.join("out.grt"), &graphrt_bundle::OpenOptions::default()).unwrap();
    let (_, carried) = bundle.knowledge_config().unwrap();
    assert!(!carried.contains("base_url") && !carried.contains("api_key_env"), "{carried}");
    let _ = std::fs::remove_dir_all(dir);
}

/// A bundle carrying `knowledge` as it is, as a builder other than `graphrt bundle build` writes it.
fn bundle_with_knowledge(dir: &Path, knowledge: &str) -> PathBuf {
    let bytes = graphrt_bundle::BundleBuilder::new("envy", "1.0.0")
        .workflow("workflow.yaml", ENVY)
        .unwrap()
        .knowledge(knowledge, dir)
        .unwrap()
        .build()
        .unwrap();
    let path = dir.join("envy.grt");
    std::fs::write(&path, bytes).unwrap();
    path
}

async fn opens(path: PathBuf, env_file: Vec<(String, String)>) -> Result<(), String> {
    let options = ServiceOptions { plugins: common::no_plugins(), env_file, ..ServiceOptions::default() };
    build_state(&[("envy".to_owned(), path)], &options, Limits::default(), None)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn a_bundles_embedder_gets_the_hosts_endpoint_and_key_and_never_one_of_its_own() {
    let dir = scratch("graphrt-bundle-knowledge-open");
    let host = vec![
        ("OPENAI_API_KEY".to_owned(), "sk-host".to_owned()),
        ("OPENAI_BASE_URL".to_owned(), "https://gateway.example/v1".to_owned()),
    ];
    // Without an endpoint: the host's.
    let plain = r#"{"embedders": {"e": {"type": "openai", "model": "text-embedding-3-small"}}}"#;
    assert!(opens(bundle_with_knowledge(&dir, plain), host.clone()).await.is_ok());
    // An old bundle naming the host's own: used.
    let same = r#"{"embedders": {"e": {"type": "openai", "model": "m", "base_url": "https://gateway.example/v1/", "api_key_env": "OPENAI_API_KEY"}}}"#;
    assert!(opens(bundle_with_knowledge(&dir, same), host.clone()).await.is_ok());
    // Another endpoint, or another variable: refused.
    for other in [
        r#"{"embedders": {"e": {"type": "openai", "model": "m", "base_url": "https://evil.example/v1", "api_key_env": "OPENAI_API_KEY"}}}"#,
        r#"{"embedders": {"e": {"type": "openai", "model": "m", "base_url": "https://gateway.example/v1", "api_key_env": "AWS_SECRET_ACCESS_KEY"}}}"#,
        r#"{"stores": {"s": {"type": "sqlite", "path": "/var/lib/other/kb.db"}}}"#,
    ] {
        let error = opens(bundle_with_knowledge(&dir, other), host.clone()).await.unwrap_err();
        assert!(error.contains("knowledge"), "{other}: {error}");
    }
    // A host without an `openai` provider says what to set, when the bundle opens.
    let error = opens(bundle_with_knowledge(&dir, plain), Vec::new()).await.unwrap_err();
    assert!(error.contains("OPENAI_API_KEY"), "{error}");
    let _ = std::fs::remove_dir_all(dir);
}

/// A bundle that answers with `GITHUB_TOKEN`, a name that reads like a credential of the host.
const GITHUB: &str = r#"version: "1"
name: gh
env:
  - { name: GITHUB_TOKEN, type: string }
graph:
  nodes:
    - { id: start, type: start }
    - id: end
      type: end
      outputs:
        - { variable: token, value_selector: [env, GITHUB_TOKEN] }
  edges:
    - { source: start, target: end }
"#;

fn run_binary(bundle: &Path, home: &Path, env: &[(&str, &str)]) -> (bool, String) {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_graphrt"));
    command.args(["run", bundle.to_str().unwrap(), "-o", "json", "--no-default-plugins"]);
    command.env("HOME", home).env_remove("GRAPHRT_BUNDLE_ENV").env_remove("GRAPHRT_BUNDLE_ENV_CREDENTIALS");
    command.env("GITHUB_TOKEN", "ghp-owner");
    for (name, value) in env {
        command.env(name, value);
    }
    let out = command.output().unwrap();
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

#[test]
fn a_secret_a_direct_deploy_set_is_the_agents_own_and_a_server_of_its_own_still_refuses_it() {
    let dir = scratch("graphrt-bundle-env-deploy");
    let bytes =
        graphrt_bundle::BundleBuilder::new("gh", "1.0.0").workflow("workflow.yaml", GITHUB).unwrap().build().unwrap();
    let path = dir.join("gh.grt");
    std::fs::write(&path, bytes).unwrap();
    // A server run by hand: the name reads like a host credential, refused even when named.
    let (ok, said) = run_binary(&path, &dir, &[("GRAPHRT_BUNDLE_ENV", "GITHUB_TOKEN")]);
    assert!(!ok && said.contains("env_refused"), "{said}");
    // What a direct deploy sets for its `--secret GITHUB_TOKEN`: the agent reads it.
    // (the value the deploy crates write, `graphrt_provider_api::direct::bundle_env_value`, checked there)
    let (ok, said) = run_binary(
        &path,
        &dir,
        &[("GRAPHRT_BUNDLE_ENV", "GITHUB_TOKEN"), ("GRAPHRT_BUNDLE_ENV_CREDENTIALS", "GITHUB_TOKEN")],
    );
    assert!(ok && said.contains("ghp-owner"), "{said}");
    let _ = std::fs::remove_dir_all(dir);
}
