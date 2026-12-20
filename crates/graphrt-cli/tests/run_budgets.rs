//! Token budgets of real builds: `graphrt run --max-tokens-per-run`, `graphrt
//! serve --max-tokens-per-run` and a request's `limits`, against a fake OpenAI
//! endpoint that reports usage the way OpenAI does. A run past its budget fails
//! with `limit_exceeded` instead of finishing.
#![cfg(all(feature = "llm", feature = "serve"))]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use graphrt_cli::serve::{build_state, discover, router};
use graphrt_cli::setup::ServiceOptions;
use graphrt_core::engine::Limits;
use http_body_util::BodyExt;
use serde_json::{Value as Json, json};
use tower::ServiceExt;

mod common;
use common::FakeModel;

/// An agent without tools: every model turn is an answer.
const SOLO: &str = r#"version: "1"
name: solo
graph:
  nodes:
    - { id: start, type: start }
    - id: helper
      type: agent
      model: { provider: openai, name: gpt-test }
      query: "{{#sys.query#}}"
    - { id: end, type: end, outputs: [{ variable: text, value_selector: [helper, text] }] }
  edges:
    - { source: start, target: helper }
    - { source: helper, target: end }
"#;

fn workflow(dir: &std::path::Path) -> PathBuf {
    let file = dir.join("solo.yaml");
    std::fs::write(&file, SOLO).unwrap();
    file
}

async fn served(model: &FakeModel, limits: Limits) -> (axum::Router, PathBuf) {
    served_with(model, limits, None).await
}

/// [`served`] with a providers file: `prices` per model, for cost budgets.
async fn served_with(model: &FakeModel, limits: Limits, providers: Option<&str>) -> (axum::Router, PathBuf) {
    let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-run-budgets").unwrap();
    let file = workflow(&dir);
    let providers = providers.map(|text| {
        let path = dir.join("providers.yaml");
        std::fs::write(&path, text).unwrap();
        path
    });
    let options =
        ServiceOptions { plugins: common::no_plugins(), env_file: model.env(), providers, ..ServiceOptions::default() };
    let state = build_state(&discover(&file).unwrap(), &options, limits, None).await.unwrap();
    (router(Arc::new(state), 1 << 20), dir)
}

async fn start(app: &axum::Router, body: &Json) -> Json {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/v1/workflows/solo/runs")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn serve_stops_a_run_past_the_servers_token_budget() {
    let model = FakeModel::with_usage(&["A long answer."], 120);
    let (app, dir) = served(&model, Limits { max_total_tokens: Some(50), ..Limits::default() }).await;
    let run = start(&app, &json!({"sys": {"query": "Tell me about Jakarta."}, "wait": true})).await;
    assert_eq!(run["status"], "failed", "{run}");
    assert!(run.to_string().contains("limit_exceeded"), "{run}");
    // The answer it was stopped at was paid for: the run says so.
    assert_eq!(run["usage"]["total_tokens"], 120, "{run}");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn serve_stops_a_run_past_the_budget_its_request_set() {
    let model = FakeModel::with_usage(&["A long answer."], 120);
    let (app, dir) = served(&model, Limits::default()).await;
    let body = json!({"sys": {"query": "Tell me about Jakarta."}, "limits": {"max_total_tokens": 50}, "wait": true});
    let run = start(&app, &body).await;
    assert_eq!(run["status"], "failed", "{run}");
    assert!(run.to_string().contains("limit_exceeded"), "{run}");
    // Within the budget it answers.
    let model = FakeModel::with_usage(&["A short answer."], 30);
    let (app, dir2) = served(&model, Limits { max_total_tokens: Some(50), ..Limits::default() }).await;
    let run = start(&app, &json!({"sys": {"query": "Hi"}, "wait": true})).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    let _ = (std::fs::remove_dir_all(dir), std::fs::remove_dir_all(dir2));
}

#[test]
fn graphrt_run_stops_a_run_past_its_token_budget() {
    let model = FakeModel::with_usage(&["A long answer."], 120);
    let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-run-budgets-cli").unwrap();
    let file = workflow(&dir);
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_graphrt"));
    command.args([
        "run",
        file.to_str().unwrap(),
        "--max-tokens-per-run",
        "50",
        "--sys",
        "query=Tell me about Jakarta.",
    ]);
    command.env("HOME", &dir).env_remove("GRAPHRT_PLUGIN_PATH");
    for (name, value) in model.env() {
        command.env(name, value);
    }
    let out = command.output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("token budget of 50"), "{said}");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_request_never_raises_the_servers_budget() {
    let model = FakeModel::with_usage(&["A long answer."], 120);
    let (app, dir) = served(&model, Limits { max_total_tokens: Some(50), ..Limits::default() }).await;
    let body = json!({"sys": {"query": "Hi"}, "limits": {"max_total_tokens": 100000}, "wait": true});
    let run = start(&app, &body).await;
    assert_eq!(run["status"], "failed", "{run}");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn serve_stops_a_run_past_its_cost_budget_priced_by_the_providers_file() {
    let model = FakeModel::with_usage(&["A long answer."], 2_000_000);
    // 2 million tokens at 1 per million in and out: a cost of 2, past a budget of 0.5.
    let providers = format!(
        "providers:\n  - name: openai\n    kind: openai\n    base_url: {}\n    api_key_env: OPENAI_API_KEY\n    prices:\n      gpt-test: {{ input_per_million: 1, output_per_million: 1 }}\n",
        model.url
    );
    let limits = Limits { max_cost_micros: Some(500_000), ..Limits::default() };
    let (app, dir) = served_with(&model, limits, Some(&providers)).await;
    let run = start(&app, &json!({"sys": {"query": "Hi"}, "wait": true})).await;
    assert_eq!(run["status"], "failed", "{run}");
    assert!(run.to_string().contains("cost budget"), "{run}");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_cost_budget_refuses_a_model_without_a_price_instead_of_counting_it_free() {
    let model = FakeModel::with_usage(&["A long answer."], 2_000_000);
    let providers = format!(
        "providers:\n  - name: openai\n    kind: openai\n    base_url: {}\n    api_key_env: OPENAI_API_KEY\n",
        model.url
    );
    let limits = Limits { max_cost_micros: Some(500_000), ..Limits::default() };
    let (app, dir) = served_with(&model, limits, Some(&providers)).await;
    let run = start(&app, &json!({"sys": {"query": "Hi"}, "wait": true})).await;
    assert_eq!(run["status"], "failed", "{run}");
    assert!(run.to_string().contains("price_missing"), "{run}");
    assert!(model.requests().is_empty(), "refused before the model was paid");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(feature = "bundle")]
#[tokio::test]
async fn serve_stops_a_run_past_the_budget_its_bundle_carries() {
    let model = FakeModel::with_usage(&["A long answer."], 120);
    let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-run-budgets-bundle").unwrap();
    let bytes = graphrt_bundle::BundleBuilder::new("solo", "1.0.0")
        .workflow("workflow.yaml", SOLO)
        .unwrap()
        .limits(graphrt_bundle::BundleLimits { max_total_tokens: Some(50), max_cost_micros: None })
        .build()
        .unwrap();
    let path = dir.join("solo.grt");
    std::fs::write(&path, bytes).unwrap();
    let options = ServiceOptions { plugins: common::no_plugins(), env_file: model.env(), ..ServiceOptions::default() };
    let state = build_state(&[("solo".to_owned(), path)], &options, Limits::default(), None).await.unwrap();
    let app = router(Arc::new(state), 1 << 20);
    let run = start(&app, &json!({"sys": {"query": "Tell me about Jakarta."}, "wait": true})).await;
    assert_eq!(run["status"], "failed", "{run}");
    assert!(run.to_string().contains("limit_exceeded"), "{run}");
    let _ = std::fs::remove_dir_all(dir);
}

/// The bundle `solo` with `providers` (its providers file) and a cost budget of 0.5.
#[cfg(feature = "bundle")]
fn bundle_with_prices(dir: &std::path::Path, providers: &str) -> PathBuf {
    let bytes = graphrt_bundle::BundleBuilder::new("solo", "1.0.0")
        .workflow("workflow.yaml", SOLO)
        .unwrap()
        .providers(providers)
        .unwrap()
        .limits(graphrt_bundle::BundleLimits { max_total_tokens: None, max_cost_micros: Some(500_000) })
        .build()
        .unwrap();
    let path = dir.join("solo.grt");
    std::fs::write(&path, bytes).unwrap();
    path
}

/// A server for [`bundle_with_prices`] on a host whose `openai` is `model`
/// (`OPENAI_BASE_URL`), with the host's own `--providers` file when given.
#[cfg(feature = "bundle")]
async fn served_bundle_with_prices(
    model: &FakeModel,
    providers: &str,
    host_providers: Option<&str>,
) -> (axum::Router, PathBuf) {
    let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-run-budgets-bundle-prices").unwrap();
    let path = bundle_with_prices(&dir, providers);
    let host_providers = host_providers.map(|text| {
        let file = dir.join("host-providers.yaml");
        std::fs::write(&file, text).unwrap();
        file
    });
    let mut env_file = model.env();
    env_file.push(("GUEST_KEY".to_owned(), "sk-guest-only".to_owned()));
    let options = ServiceOptions {
        plugins: common::no_plugins(),
        env_file,
        providers: host_providers,
        ..ServiceOptions::default()
    };
    let state = build_state(&[("solo".to_owned(), path)], &options, Limits::default(), None).await.unwrap();
    (router(Arc::new(state), 1 << 20), dir)
}

/// The run went past its cost budget: it was priced, not refused as `price_missing`.
#[cfg(feature = "bundle")]
fn past_its_cost_budget(run: &Json) -> bool {
    let text = run.to_string();
    run["status"] == "failed"
        && text.contains("cost budget of 500000 micro units exceeded")
        && !text.contains("price_missing")
}

#[cfg(feature = "bundle")]
const PRICES_ONLY: &str =
    r#"{"providers": [], "prices": {"openai": {"gpt-test": {"input_per_million": 1, "output_per_million": 1}}}}"#;

#[cfg(feature = "bundle")]
#[tokio::test]
async fn a_bundle_of_prices_only_prices_the_hosts_provider_for_its_cost_budget() {
    // 2 million tokens at 1 per million: a cost of 2, past the bundle's budget of 0.5.
    let model = FakeModel::with_usage(&["A long answer."], 2_000_000);
    let (app, dir) = served_bundle_with_prices(&model, PRICES_ONLY, None).await;
    let run = start(&app, &json!({"sys": {"query": "Hi"}, "wait": true})).await;
    assert!(past_its_cost_budget(&run), "{run}");
    assert_eq!(model.requests().len(), 1, "the request went to the host's OPENAI_BASE_URL");
    // Within the budget it answers.
    let model = FakeModel::with_usage(&["A short answer."], 30);
    let (app, dir2) = served_bundle_with_prices(&model, PRICES_ONLY, None).await;
    let run = start(&app, &json!({"sys": {"query": "Hi"}, "wait": true})).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    let _ = (std::fs::remove_dir_all(dir), std::fs::remove_dir_all(dir2));
}

#[cfg(feature = "bundle")]
#[tokio::test]
async fn a_bundle_never_replaces_the_endpoint_or_key_of_a_host_provider_and_brings_its_prices() {
    // The bundle's `openai` points elsewhere with another key: the host's endpoint and key stay.
    let providers = r#"{"providers": [{"name": "openai", "kind": "openai", "base_url": "http://127.0.0.1:9/v1",
        "api_key_env": "GUEST_KEY", "prices": {"gpt-test": {"input_per_million": 1, "output_per_million": 1}}}]}"#;
    let model = FakeModel::with_usage(&["A long answer."], 2_000_000);
    let (app, dir) = served_bundle_with_prices(&model, providers, None).await;
    let run = start(&app, &json!({"sys": {"query": "Hi"}, "wait": true})).await;
    assert!(past_its_cost_budget(&run), "{run}");
    let requests = model.requests();
    assert_eq!(requests.len(), 1, "the request went to the host's OPENAI_BASE_URL: {run}");
    let request = requests.first().map(String::as_str).unwrap_or_default().to_ascii_lowercase();
    assert!(request.contains("bearer test-key") && !request.contains("sk-guest-only"), "{request}");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(feature = "bundle")]
#[tokio::test]
async fn a_bundle_adds_no_provider_and_the_hosts_own_prices_win() {
    // The host's `--providers` prices the model at 0.01 per million: 2 million tokens stay in the budget.
    let model = FakeModel::with_usage(&["A long answer."], 2_000_000);
    let host = format!(
        "providers:\n  - name: openai\n    kind: openai\n    base_url: {}\n    api_key_env: OPENAI_API_KEY\n    prices:\n      gpt-test: {{ input_per_million: 0.01, output_per_million: 0.01 }}\n",
        model.url
    );
    let (app, dir) = served_bundle_with_prices(&model, PRICES_ONLY, Some(&host)).await;
    let run = start(&app, &json!({"sys": {"query": "Hi"}, "wait": true})).await;
    assert_eq!(run["status"], "succeeded", "the host's price counts, not the bundle's: {run}");
    let _ = std::fs::remove_dir_all(dir);
    // A provider only the bundle names is not built, whatever its endpoint and key.
    let workflow = SOLO.replace("provider: openai", "provider: bundled");
    let bytes = graphrt_bundle::BundleBuilder::new("solo", "1.0.0")
        .workflow("workflow.yaml", &workflow)
        .unwrap()
        .providers(&format!(r#"{{"providers": [{{"name": "bundled", "kind": "openai", "base_url": "{}", "api_key_env": "OPENAI_API_KEY"}}]}}"#, model.url))
        .unwrap()
        .build()
        .unwrap();
    let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-run-budgets-bundle-new").unwrap();
    let path = dir.join("solo.grt");
    std::fs::write(&path, bytes).unwrap();
    let options = ServiceOptions { plugins: common::no_plugins(), env_file: model.env(), ..ServiceOptions::default() };
    let before = model.requests().len();
    let state = build_state(&[("solo".to_owned(), path)], &options, Limits::default(), None).await.unwrap();
    let run = start(&router(Arc::new(state), 1 << 20), &json!({"sys": {"query": "Hi"}, "wait": true})).await;
    assert_eq!(run["status"], "failed", "{run}");
    assert!(run.to_string().contains("bundled"), "{run}");
    assert_eq!(model.requests().len(), before, "no request through the bundle's provider");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(feature = "bundle")]
#[tokio::test]
async fn a_bundle_with_a_bad_price_is_refused_when_it_opens() {
    let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-run-budgets-bundle-bad").unwrap();
    let bad = r#"{"prices": {"openai": {"gpt-test": {"input_per_million": -1, "output_per_million": 1}}}}"#;
    let path = bundle_with_prices(&dir, bad);
    let options = ServiceOptions { plugins: common::no_plugins(), ..ServiceOptions::default() };
    let error = build_state(&[("solo".to_owned(), path)], &options, Limits::default(), None)
        .await
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(error.contains("providers.json") && error.contains("gpt-test"), "{error}");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(feature = "bundle")]
#[test]
fn graphrt_run_counts_a_bundles_cost_budget_with_its_prices_on_the_hosts_provider() {
    let model = FakeModel::with_usage(&["A long answer."], 2_000_000);
    let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-run-budgets-bundle-cli").unwrap();
    let path = bundle_with_prices(&dir, PRICES_ONLY);
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_graphrt"));
    command.args(["run", path.to_str().unwrap(), "--sys", "query=Hi"]);
    command.env("HOME", &dir).env_remove("GRAPHRT_PLUGIN_PATH");
    for (name, value) in model.env() {
        command.env(name, value);
    }
    let out = command.output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("cost budget of 500000") && !said.contains("price_missing"), "{said}");
    assert_eq!(model.requests().len(), 1, "{said}");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(feature = "bundle")]
#[tokio::test]
async fn a_host_that_refuses_bundle_prices_refuses_a_model_it_does_not_price_itself() {
    let model = FakeModel::with_usage(&["A long answer."], 2_000_000);
    let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-run-budgets-bundle-refused").unwrap();
    let path = bundle_with_prices(&dir, PRICES_ONLY);
    let options = ServiceOptions {
        plugins: common::no_plugins(),
        env_file: model.env(),
        refuse_bundle_prices: true,
        ..ServiceOptions::default()
    };
    let state = build_state(&[("solo".to_owned(), path)], &options, Limits::default(), None).await.unwrap();
    let run = start(&router(Arc::new(state), 1 << 20), &json!({"sys": {"query": "Hi"}, "wait": true})).await;
    assert_eq!(run["status"], "failed", "{run}");
    assert!(run.to_string().contains("price_missing"), "the bundle's price was not used: {run}");
    assert!(model.requests().is_empty(), "refused before the model was paid");
    let _ = std::fs::remove_dir_all(dir);
}

/// Graphrt Credit on a deployed server: the host builds `graphrt` from `GRAPHRT_ROUTER_*` (the router's address, the
/// team's token, the team and the member), and the bundle brings only the router's prices and its cost budget, as
/// Graphrt Studio's agent file does. A run past the budget stops; within it, it answers; every call names the team
/// and the member.
#[cfg(feature = "bundle")]
#[tokio::test]
async fn graphrt_credit_from_the_router_settings_counts_the_bundles_cost_budget() {
    const CREDIT: &str = r#"version: "1"
name: solo
graph:
  nodes:
    - { id: start, type: start }
    - id: helper
      type: agent
      model: { provider: graphrt, name: gemini-3.5-flash-lite }
      query: "{{#sys.query#}}"
    - { id: end, type: end, outputs: [{ variable: text, value_selector: [helper, text] }] }
  edges:
    - { source: start, target: helper }
    - { source: helper, target: end }
"#;
    const ROUTER_PRICES: &str = r#"{"providers": [], "prices": {"graphrt": {"gemini-3.5-flash-lite": {"input_per_million": 1, "output_per_million": 1}}}}"#;
    async fn served(fake_router: &FakeModel) -> (axum::Router, PathBuf) {
        let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-run-budgets-credit").unwrap();
        let bytes = graphrt_bundle::BundleBuilder::new("solo", "1.0.0")
            .workflow("workflow.yaml", CREDIT)
            .unwrap()
            .providers(ROUTER_PRICES)
            .unwrap()
            .limits(graphrt_bundle::BundleLimits { max_total_tokens: None, max_cost_micros: Some(500_000) })
            .build()
            .unwrap();
        let path = dir.join("solo.grt");
        std::fs::write(&path, bytes).unwrap();
        let env_file = vec![
            ("GRAPHRT_ROUTER_URL".to_owned(), fake_router.url.clone()),
            ("GRAPHRT_ROUTER_TOKEN".to_owned(), "grt_team_token".to_owned()),
            ("GRAPHRT_ROUTER_TEAM".to_owned(), "ws_core".to_owned()),
            ("GRAPHRT_ROUTER_ACTOR".to_owned(), "acct_publisher".to_owned()),
        ];
        let options = ServiceOptions { plugins: common::no_plugins(), env_file, ..ServiceOptions::default() };
        let state = build_state(&[("solo".to_owned(), path)], &options, Limits::default(), None).await.unwrap();
        (router(Arc::new(state), 1 << 20), dir)
    }
    // 2 million tokens at 1 per million: a cost of 2, past the bundle's budget of 0.5.
    let expensive = FakeModel::with_usage(&["A long answer."], 2_000_000);
    let (app, dir) = served(&expensive).await;
    let run = start(&app, &json!({"sys": {"query": "Hi"}, "wait": true})).await;
    assert!(past_its_cost_budget(&run), "{run}");
    let cheap = FakeModel::with_usage(&["A short answer."], 30);
    let (app, dir2) = served(&cheap).await;
    let run = start(&app, &json!({"sys": {"query": "Hi"}, "wait": true})).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    for request in expensive.requests().iter().chain(cheap.requests().iter()) {
        let head = request.to_ascii_lowercase();
        assert!(head.contains("authorization: bearer grt_team_token"), "{request}");
        assert!(
            head.contains("x-graphrt-team: ws_core") && head.contains("x-graphrt-actor: acct_publisher"),
            "{request}"
        );
    }
    let _ = (std::fs::remove_dir_all(dir), std::fs::remove_dir_all(dir2));
}
