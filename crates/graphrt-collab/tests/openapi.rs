//! `docs/schemas/collab-v1.openapi.json` against the router of the collaboration server.
//!
//! The spec lists exactly the stable routes the router has: every route of `http.rs` but the
//! invite page, the browser sign in with an identity provider and the plugin services, which stay
//! preview. A scenario then calls every operation on a real server, and each answer must carry a
//! status the spec lists for that operation and a body that validates against its schema. An
//! operation the scenario does not reach fails the test, so a route cannot be added to the spec
//! without a call that proves it, nor to the router without an entry in the spec.

#![cfg(all(feature = "server", feature = "client"))]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request};
use graphrt_collab::ProjectDoc;
use graphrt_collab::client::{Api, LiveEvent, LiveOptions, LiveProject, TokenSource};
use graphrt_collab::server::http::router;
use graphrt_collab::server::{CollabConfig, Options, Server};
use graphrt_console::Role;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const SECRETS_KEY: &str = "a1a2a3a4a5a6a7a8b1b2b3b4b5b6b7b8c1c2c3c4c5c6c7c8d1d2d3d4d5d6d7d8";
/// SHA-256 of `s3cret`: the secret of the web client `studio`.
const CLIENT_SECRET: &str = "s3cret";
const CLIENT_SECRET_SHA256: &str = "1ec1c26b50d5d3c58d9583181af8076655fe00756bf7285940ba3670f99fcba0";
const NO_WORKSPACE: &str = "ws_000000000000000000000000";
const NO_PROJECT: &str = "pr_000000000000000000000000";

fn spec() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/schemas/collab-v1.openapi.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("spec file")).expect("spec is JSON")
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

/// What stays preview: the invite page, the browser sign in with an identity provider (they need
/// one, and the page is not a contract of data), the plugin services and the operator's admin
/// API (`/v1/admin/*`, off unless configured).
fn is_frozen(path: &str) -> bool {
    !(matches!(path, "/join" | "/join.js" | "/v1/auth/login" | "/v1/auth/callback")
        || path.contains("/services")
        || path.starts_with("/v1/admin/"))
}

/// `(METHOD, path)` of every frozen route `http.rs` declares, read from
/// `.route("<path>", get(..).post(..))` calls.
fn router_operations() -> BTreeSet<(String, String)> {
    let source =
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/server/http.rs")).expect("http.rs");
    let mut operations = BTreeSet::new();
    for chunk in source.split(".route(").skip(1) {
        let Some(rest) = chunk.trim_start().strip_prefix('"') else { continue };
        let Some((path, handlers)) = rest.split_once('"') else { continue };
        if !is_frozen(path) {
            continue;
        }
        let handlers = handlers.lines().next().unwrap_or_default();
        let mut found = false;
        for method in ["get", "post", "delete", "patch", "put"] {
            let pattern = format!("{method}(");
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
    assert!(missing_from_spec.is_empty(), "routes without an entry in collab-v1.openapi.json: {missing_from_spec:?}");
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
    for reference in text.split("\"$ref\":\"#/components/parameters/").skip(1) {
        let name = reference.split('"').next().unwrap();
        assert!(spec["components"]["parameters"].get(name).is_some(), "unresolved parameter `{name}`");
    }
}

// ---- the scenario

enum Auth<'a> {
    None,
    Bearer(&'a str),
    Basic(&'a str, &'a str),
}

struct Harness {
    app: axum::Router,
    spec: Value,
    /// `(METHOD, path template, status)` of every answer seen.
    seen: BTreeSet<(String, String, u16)>,
    calls: u32,
    validators: BTreeMap<String, jsonschema::Validator>,
}

fn validator(spec: &Value, schema: &Value) -> jsonschema::Validator {
    let mut root = schema.clone();
    root["components"] = spec["components"].clone();
    jsonschema::validator_for(&root).expect("the schema compiles")
}

impl Harness {
    async fn raw(&self, request: Request<Body>) -> (u16, Vec<u8>) {
        let response = self.app.clone().oneshot(request).await.expect("response");
        let status = response.status().as_u16();
        (status, response.into_body().collect().await.expect("body").to_bytes().to_vec())
    }

    /// Calls `method template` at `uri` and checks the answer against the spec.
    async fn call(
        &mut self,
        method: Method,
        template: &str,
        uri: &str,
        auth: Auth<'_>,
        body: Option<Value>,
        expect: u16,
    ) -> Value {
        use base64::Engine as _;
        // Each call comes from its own address, so the limit on sign in attempts (per address) is not met by accident.
        self.calls += 1;
        let mut request = Request::builder()
            .method(method.clone())
            .uri(uri)
            .header("x-forwarded-for", format!("10.0.{}.{}", self.calls / 250, self.calls % 250));
        match auth {
            Auth::None => {}
            Auth::Bearer(token) => request = request.header("authorization", format!("Bearer {token}")),
            Auth::Basic(id, secret) => {
                let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{id}:{secret}"));
                request = request.header("authorization", format!("Basic {encoded}"));
            }
        }
        let request = match &body {
            Some(body) => request.header("content-type", "application/json").body(Body::from(body.to_string())),
            None => request.body(Body::empty()),
        }
        .unwrap();
        let (status, bytes) = self.raw(request).await;
        let label = format!("{method} {uri}");
        assert_eq!(status, expect, "{label}: {}", String::from_utf8_lossy(&bytes));
        let operation = self.spec["paths"][template][method.as_str().to_lowercase()].clone();
        assert!(operation.is_object(), "{label}: the spec has no operation `{method} {template}`");
        let documented = &operation["responses"][status.to_string()];
        assert!(
            documented.is_object(),
            "{label}: the spec does not list status {status}: {}",
            String::from_utf8_lossy(&bytes)
        );
        self.seen.insert((method.as_str().to_owned(), template.to_owned(), status));
        let parsed = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
        if let Some(schema) = documented["content"]["application/json"]["schema"].as_object() {
            let key = format!("{method} {template} {status}");
            let spec = self.spec.clone();
            let validator =
                self.validators.entry(key).or_insert_with(|| validator(&spec, &Value::Object(schema.clone())));
            let errors: Vec<String> =
                validator.iter_errors(&parsed).map(|e| format!("{e} at {}", e.instance_path())).collect();
            assert!(errors.is_empty(), "{label}: {status} body does not match the spec: {errors:?}\n{parsed}");
        } else if documented["content"]["application/json"].is_null() && parsed.is_object() {
            panic!("{label}: the spec lists status {status} without a JSON body, but the answer has one: {parsed}");
        }
        parsed
    }

    async fn ok(&mut self, method: Method, template: &str, uri: &str, token: &str, body: Option<Value>) -> Value {
        self.call(method, template, uri, Auth::Bearer(token), body, 200).await
    }
}

async fn start() -> (Harness, Arc<Server>, std::path::PathBuf, tokio::net::TcpListener) {
    let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-collab-openapi").expect("temp dir");
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = tcp.local_addr().unwrap().port();
    let yaml = format!(
        "public_url: http://127.0.0.1:{port}\nbehind_proxy: true\ndata_dir: {}\nlimits: {{ requests_per_minute: 6000, messages_per_second: 500 }}\nauth:\n  web_clients:\n    - id: studio\n      redirect_uris: [\"https://studio.example/cb\"]\n      secret_sha256: {CLIENT_SECRET_SHA256}\n",
        dir.display()
    );
    let config: CollabConfig = graphrt_core::yaml::from_str(&yaml, true).unwrap();
    let server = Server::open(Options {
        config,
        signing_key: None,
        secrets_key: Some(SECRETS_KEY.into()),
        client_ids: Default::default(),
        client_secrets: Default::default(),
        verifiers: None,
    })
    .unwrap();
    let harness =
        Harness { app: router(&server), spec: spec(), seen: BTreeSet::new(), calls: 0, validators: BTreeMap::new() };
    (harness, server, dir, tcp)
}

fn ws_path(ws: &str, rest: &str) -> String {
    format!("/v1/workspaces/{ws}{rest}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_stable_route_answers_what_the_spec_says() {
    let (mut h, server, dir, tcp) = start().await;
    let port = tcp.local_addr().unwrap().port();
    let stop = {
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let running = Arc::clone(&server);
        tokio::spawn(async move {
            graphrt_collab::server::http::serve_on(running, tcp, async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
        });
        stop
    };
    const GET: Method = Method::GET;
    const POST: Method = Method::POST;
    const PUT: Method = Method::PUT;
    const PATCH: Method = Method::PATCH;
    const DELETE: Method = Method::DELETE;

    // ---- public
    for (template, text) in [("/healthz", "ok"), ("/readyz", "ready")] {
        let (status, bytes) = h.raw(Request::get(template).body(Body::empty()).unwrap()).await;
        assert_eq!((status, String::from_utf8(bytes).unwrap().as_str()), (200, text));
        h.seen.insert(("GET".into(), template.into(), 200));
    }
    let info = h.call(GET, "/v1/info", "/v1/info", Auth::None, None, 200).await;
    assert_eq!(info["protocol"], "graphrt-collab.v1");

    // ---- an invite makes the first owner
    let (workspace, code) = server.bootstrap_invite("Team", Role::Owner, None, 1).unwrap();
    let preview = h
        .call(POST, "/v1/invites/preview", "/v1/invites/preview", Auth::None, Some(json!({ "code": code })), 200)
        .await;
    assert_eq!(preview["workspace"]["name"], "Team");
    h.call(
        POST,
        "/v1/invites/preview",
        "/v1/invites/preview",
        Auth::None,
        Some(json!({ "code": "gci1.ws_000000000000000000000000.x" })),
        404,
    )
    .await;
    h.call(POST, "/v1/invites/preview", "/v1/invites/preview", Auth::None, Some(json!({})), 400).await;
    h.call(POST, "/v1/invites/redeem", "/v1/invites/redeem", Auth::None, Some(json!({ "code": code })), 400).await;
    h.call(
        POST,
        "/v1/invites/redeem",
        "/v1/invites/redeem",
        Auth::None,
        Some(json!({ "code": "gci1.ws_000000000000000000000000.x", "name": "Ana" })),
        404,
    )
    .await;
    let joined = h
        .call(
            POST,
            "/v1/invites/redeem",
            "/v1/invites/redeem",
            Auth::None,
            Some(json!({ "code": code, "name": "Ana", "device": "test" })),
            200,
        )
        .await;
    assert_eq!(joined["role"], "owner");
    assert_eq!(joined["workspace"]["id"], workspace.as_str());
    let ana = joined["access_token"].as_str().unwrap().to_owned();
    let ana_refresh = joined["refresh_token"].as_str().unwrap().to_owned();
    let ana_id = joined["account"]["id"].as_str().unwrap().to_owned();

    // ---- tokens
    h.call(GET, "/v1/me", "/v1/me", Auth::None, None, 401).await;
    let me = h.ok(GET, "/v1/me", "/v1/me", &ana, None).await;
    assert_eq!(me["account"]["name"], "Ana");
    let refreshed = h
        .call(
            POST,
            "/v1/auth/token",
            "/v1/auth/token",
            Auth::None,
            Some(json!({ "grant_type": "refresh_token", "refresh_token": ana_refresh })),
            200,
        )
        .await;
    assert_ne!(refreshed["refresh_token"], json!(ana_refresh), "a refresh token is used once");
    let ana_refresh = refreshed["refresh_token"].as_str().unwrap().to_owned();
    h.call(
        POST,
        "/v1/auth/token",
        "/v1/auth/token",
        Auth::None,
        Some(json!({ "grant_type": "refresh_token", "refresh_token": "nope" })),
        401,
    )
    .await;
    h.call(POST, "/v1/auth/token", "/v1/auth/token", Auth::None, Some(json!({ "grant_type": "password" })), 400).await;
    h.call(POST, "/v1/auth/token", "/v1/auth/token", Auth::None, Some(json!({ "grant_type": "authorization_code", "code": "x", "code_verifier": "y", "redirect_uri": "http://127.0.0.1:1/cb" })), 401).await;
    let scoped = h.ok(POST, "/v1/auth/scoped", "/v1/auth/scoped", &ana, Some(json!({ "workspace": workspace }))).await;
    let ana_ws = scoped["access_token"].as_str().unwrap().to_owned();
    h.call(
        POST,
        "/v1/auth/scoped",
        "/v1/auth/scoped",
        Auth::Bearer(&ana),
        Some(json!({ "workspace": NO_WORKSPACE })),
        404,
    )
    .await;
    h.call(
        POST,
        "/v1/auth/scoped",
        "/v1/auth/scoped",
        Auth::Bearer(&ana_ws),
        Some(json!({ "workspace": workspace })),
        403,
    )
    .await;
    h.call(POST, "/v1/auth/scoped", "/v1/auth/scoped", Auth::Bearer(&ana), Some(json!({})), 400).await;

    // ---- workspaces
    let listed = h.ok(GET, "/v1/workspaces", "/v1/workspaces", &ana, None).await;
    assert_eq!(listed["workspaces"][0]["name"], "Team");
    let extra = h
        .call(POST, "/v1/workspaces", "/v1/workspaces", Auth::Bearer(&ana), Some(json!({ "name": "Extra" })), 201)
        .await;
    let extra_id = extra["id"].as_str().unwrap().to_owned();
    h.call(POST, "/v1/workspaces", "/v1/workspaces", Auth::Bearer(&ana), Some(json!({ "name": "  " })), 400).await;
    let detail = h.ok(GET, "/v1/workspaces/{ws}", &ws_path(&workspace, ""), &ana, None).await;
    assert_eq!(detail["members_list"][0]["role"], "owner");
    h.call(GET, "/v1/workspaces/{ws}", &ws_path(NO_WORKSPACE, ""), Auth::Bearer(&ana), None, 404).await;
    h.ok(PATCH, "/v1/workspaces/{ws}", &ws_path(&workspace, ""), &ana, Some(json!({ "name": "Team A" }))).await;
    h.call(
        PATCH,
        "/v1/workspaces/{ws}",
        &ws_path(&workspace, ""),
        Auth::Bearer(&ana),
        Some(json!({ "name": "" })),
        400,
    )
    .await;

    // ---- invites and members
    let invite = h
        .call(
            POST,
            "/v1/workspaces/{ws}/invites",
            &ws_path(&workspace, "/invites"),
            Auth::Bearer(&ana),
            Some(json!({ "role": "operator", "max_uses": 3 })),
            201,
        )
        .await;
    let invite_code = invite["code"].as_str().unwrap().to_owned();
    let invite_id = invite["id"].as_str().unwrap().to_owned();
    h.call(
        POST,
        "/v1/workspaces/{ws}/invites",
        &ws_path(&workspace, "/invites"),
        Auth::Bearer(&ana),
        Some(json!({ "role": "operator", "max_uses": 0 })),
        400,
    )
    .await;
    let invites = h.ok(GET, "/v1/workspaces/{ws}/invites", &ws_path(&workspace, "/invites"), &ana, None).await;
    assert_eq!(invites["invites"][0]["id"], invite_id.as_str());
    let budi = h
        .call(
            POST,
            "/v1/invites/redeem",
            "/v1/invites/redeem",
            Auth::None,
            Some(json!({ "code": invite_code, "name": "Budi" })),
            200,
        )
        .await;
    let budi_token = budi["access_token"].as_str().unwrap().to_owned();
    let budi_id = budi["account"]["id"].as_str().unwrap().to_owned();
    // A signed in account joins with the invite too.
    let citra = h
        .call(
            POST,
            "/v1/invites/redeem",
            "/v1/invites/redeem",
            Auth::None,
            Some(json!({ "code": invite_code, "name": "Citra" })),
            200,
        )
        .await;
    let citra_token = citra["access_token"].as_str().unwrap().to_owned();
    h.call(
        POST,
        "/v1/invites/redeem",
        "/v1/invites/redeem",
        Auth::Bearer(&citra_token),
        Some(json!({ "code": invite_code })),
        200,
    )
    .await;
    let members = h.ok(GET, "/v1/workspaces/{ws}/members", &ws_path(&workspace, "/members"), &ana, None).await;
    assert_eq!(members["members"].as_array().unwrap().len(), 3);
    h.ok(
        PUT,
        "/v1/workspaces/{ws}/members/{account}",
        &ws_path(&workspace, &format!("/members/{budi_id}")),
        &ana,
        Some(json!({ "role": "viewer" })),
    )
    .await;
    h.call(
        PUT,
        "/v1/workspaces/{ws}/members/{account}",
        &ws_path(&workspace, "/members/acct_nobody"),
        Auth::Bearer(&ana),
        Some(json!({ "role": "viewer" })),
        404,
    )
    .await;
    h.call(
        PUT,
        "/v1/workspaces/{ws}/members/{account}",
        &ws_path(&workspace, &format!("/members/{ana_id}")),
        Auth::Bearer(&ana),
        Some(json!({ "role": "viewer" })),
        409,
    )
    .await;
    h.call(
        PUT,
        "/v1/workspaces/{ws}/members/{account}",
        &ws_path(&workspace, &format!("/members/{ana_id}")),
        Auth::Bearer(&budi_token),
        Some(json!({ "role": "viewer" })),
        403,
    )
    .await;
    h.call(
        PUT,
        "/v1/workspaces/{ws}/members/{account}",
        &ws_path(&workspace, &format!("/members/{ana_id}")),
        Auth::Bearer(&ana),
        Some(json!({ "role": "boss" })),
        400,
    )
    .await;
    h.call(
        DELETE,
        "/v1/workspaces/{ws}/members/{account}",
        &ws_path(&workspace, &format!("/members/{ana_id}")),
        Auth::Bearer(&ana),
        None,
        409,
    )
    .await;
    h.call(GET, "/v1/workspaces/{ws}/invites", &ws_path(&workspace, "/invites"), Auth::Bearer(&budi_token), None, 403)
        .await;
    h.ok(
        DELETE,
        "/v1/workspaces/{ws}/invites/{invite}",
        &ws_path(&workspace, &format!("/invites/{invite_id}")),
        &ana,
        None,
    )
    .await;
    h.call(
        DELETE,
        "/v1/workspaces/{ws}/invites/{invite}",
        &ws_path(&workspace, "/invites/inv_nobody"),
        Auth::Bearer(&ana),
        None,
        404,
    )
    .await;

    // ---- projects: a viewer reads, an operator edits
    let content = json!({ "name": "Support bot", "flow": { "version": "1", "graph": { "nodes": [], "edges": [] } } });
    h.call(
        POST,
        "/v1/workspaces/{ws}/projects",
        &ws_path(&workspace, "/projects"),
        Auth::Bearer(&budi_token),
        Some(json!({ "name": "No" })),
        403,
    )
    .await;
    let created = h
        .call(
            POST,
            "/v1/workspaces/{ws}/projects",
            &ws_path(&workspace, "/projects"),
            Auth::Bearer(&citra_token),
            Some(json!({ "name": "Support bot", "content": content })),
            201,
        )
        .await;
    let project = created["id"].as_str().unwrap().to_owned();
    h.call(
        POST,
        "/v1/workspaces/{ws}/projects",
        &ws_path(&workspace, "/projects"),
        Auth::Bearer(&ana),
        Some(json!({ "name": "" })),
        400,
    )
    .await;
    let projects =
        h.ok(GET, "/v1/workspaces/{ws}/projects", &ws_path(&workspace, "/projects"), &budi_token, None).await;
    assert_eq!(projects["projects"][0]["name"], "Support bot");
    let one = h
        .ok(
            GET,
            "/v1/workspaces/{ws}/projects/{project}",
            &ws_path(&workspace, &format!("/projects/{project}")),
            &budi_token,
            None,
        )
        .await;
    assert_eq!(one["content"]["name"], "Support bot");
    assert_eq!(one["role"], "viewer");
    h.call(
        GET,
        "/v1/workspaces/{ws}/projects/{project}",
        &ws_path(&workspace, &format!("/projects/{NO_PROJECT}")),
        Auth::Bearer(&ana),
        None,
        404,
    )
    .await;
    h.ok(
        PATCH,
        "/v1/workspaces/{ws}/projects/{project}",
        &ws_path(&workspace, &format!("/projects/{project}")),
        &citra_token,
        Some(json!({ "name": "Support" })),
    )
    .await;
    h.call(
        PATCH,
        "/v1/workspaces/{ws}/projects/{project}",
        &ws_path(&workspace, &format!("/projects/{project}")),
        Auth::Bearer(&budi_token),
        Some(json!({ "name": "X" })),
        403,
    )
    .await;
    h.call(
        PATCH,
        "/v1/workspaces/{ws}/projects/{project}",
        &ws_path(&workspace, &format!("/projects/{project}")),
        Auth::Bearer(&ana),
        Some(json!({ "name": 1 })),
        400,
    )
    .await;

    // ---- versions
    let versions_path = ws_path(&workspace, &format!("/projects/{project}/versions"));
    let saved = h
        .call(
            POST,
            "/v1/workspaces/{ws}/projects/{project}/versions",
            &versions_path,
            Auth::Bearer(&citra_token),
            Some(json!({ "label": "first" })),
            200,
        )
        .await;
    let version = saved["version"].as_u64().unwrap();
    h.call(
        POST,
        "/v1/workspaces/{ws}/projects/{project}/versions",
        &versions_path,
        Auth::Bearer(&budi_token),
        Some(json!({ "label": "no" })),
        403,
    )
    .await;
    h.call(
        POST,
        "/v1/workspaces/{ws}/projects/{project}/versions",
        &versions_path,
        Auth::Bearer(&ana),
        Some(json!({ "labels": 1 })),
        400,
    )
    .await;
    let listed = h.ok(GET, "/v1/workspaces/{ws}/projects/{project}/versions", &versions_path, &budi_token, None).await;
    assert_eq!(listed["versions"][0]["label"], "first");
    let template = "/v1/workspaces/{ws}/projects/{project}/versions/{version}";
    let got = h.ok(GET, template, &format!("{versions_path}/{version}"), &budi_token, None).await;
    assert_eq!(got["content"]["name"], "Support bot");
    h.call(GET, template, &format!("{versions_path}/9999"), Auth::Bearer(&ana), None, 404).await;
    h.call(GET, template, &format!("{versions_path}/abc"), Auth::Bearer(&ana), None, 404).await;
    let restore = "/v1/workspaces/{ws}/projects/{project}/versions/{version}/restore";
    let restored = h.ok(POST, restore, &format!("{versions_path}/{version}/restore"), &citra_token, None).await;
    assert_eq!(restored["restored"], version);
    h.call(POST, restore, &format!("{versions_path}/9999/restore"), Auth::Bearer(&citra_token), None, 404).await;
    h.call(POST, restore, &format!("{versions_path}/{version}/restore"), Auth::Bearer(&budi_token), None, 403).await;

    // ---- live sync: a plain GET is refused with JSON, a WebSocket of this workspace opens
    let sync = "/v1/workspaces/{ws}/projects/{project}/sync";
    let sync_path = ws_path(&workspace, &format!("/projects/{project}/sync"));
    h.call(GET, sync, &sync_path, Auth::Bearer(&ana_ws), None, 400).await;
    h.call(GET, sync, &sync_path, Auth::Bearer(&ana), None, 401).await;
    h.call(GET, sync, &sync_path, Auth::None, None, 401).await;
    h.call(GET, sync, &ws_path(NO_WORKSPACE, &format!("/projects/{project}/sync")), Auth::Bearer(&ana_ws), None, 401)
        .await;
    {
        let api = Api::new(&format!("http://127.0.0.1:{port}")).unwrap();
        let (api2, access, ws2) = (api.clone(), ana.clone(), workspace.clone());
        let token: TokenSource = Arc::new(move || {
            let (api, access, ws) = (api2.clone(), access.clone(), ws2.clone());
            Box::pin(async move { api.scoped_token(&access, &ws).await.map(|(token, _)| token) })
        });
        let (live, mut events) = LiveProject::start(
            ProjectDoc::new(),
            LiveOptions {
                url: api.sync_url(&workspace, &project),
                token,
                renew_every: Duration::from_secs(240),
                max_backoff: Duration::from_secs(2),
            },
        );
        let synced = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let LiveEvent::Synced(content) = events.recv().await.expect("events") {
                    return content;
                }
            }
        })
        .await
        .expect("a sync session opens");
        assert_eq!(synced["name"], "Support bot");
        h.seen.insert(("GET".into(), sync.into(), 101));
        live.close();
    }

    // ---- audit and secrets
    let audit_path = ws_path(&workspace, "/audit");
    let audit =
        h.ok(GET, "/v1/workspaces/{ws}/audit", &format!("{audit_path}?action=project.&limit=2"), &ana, None).await;
    assert!(!audit["entries"].as_array().unwrap().is_empty(), "{audit}");
    h.call(GET, "/v1/workspaces/{ws}/audit", &format!("{audit_path}?limit=many"), Auth::Bearer(&ana), None, 400).await;
    h.call(GET, "/v1/workspaces/{ws}/audit", &audit_path, Auth::Bearer(&budi_token), None, 403).await;
    let secrets_path = ws_path(&workspace, "/secrets");
    let set = h
        .ok(
            PUT,
            "/v1/workspaces/{ws}/secrets/{name}",
            &format!("{secrets_path}/WEBHOOK_URL"),
            &ana,
            Some(json!({ "value": "https://hooks.example/x" })),
        )
        .await;
    assert_eq!(set["replaced"], false);
    h.call(
        PUT,
        "/v1/workspaces/{ws}/secrets/{name}",
        &format!("{secrets_path}/bad%20name"),
        Auth::Bearer(&ana),
        Some(json!({ "value": "x" })),
        400,
    )
    .await;
    h.call(
        PUT,
        "/v1/workspaces/{ws}/secrets/{name}",
        &format!("{secrets_path}/X"),
        Auth::Bearer(&budi_token),
        Some(json!({ "value": "x" })),
        403,
    )
    .await;
    let secrets = h.ok(GET, "/v1/workspaces/{ws}/secrets", &secrets_path, &ana, None).await;
    assert_eq!(secrets["secrets"][0]["name"], "WEBHOOK_URL");
    assert!(!secrets.to_string().contains("hooks.example"), "a value is never listed");
    h.ok(DELETE, "/v1/workspaces/{ws}/secrets/{name}", &format!("{secrets_path}/WEBHOOK_URL"), &ana, None).await;

    // ---- web client: manager, and deleting as the client
    let manager = ws_path(&extra_id, "/manager");
    let own_token =
        h.ok(POST, "/v1/auth/scoped", "/v1/auth/scoped", &ana, Some(json!({ "workspace": extra_id }))).await;
    assert_eq!(own_token["role"], "owner");
    h.call(
        PUT,
        "/v1/workspaces/{ws}/manager",
        &manager,
        Auth::Bearer(&ana),
        Some(json!({ "client_id": "studio", "client_secret": "wrong" })),
        401,
    )
    .await;
    h.call(
        PUT,
        "/v1/workspaces/{ws}/manager",
        &manager,
        Auth::Bearer(&ana),
        Some(json!({ "client_id": "studio" })),
        400,
    )
    .await;
    let put = h
        .ok(
            PUT,
            "/v1/workspaces/{ws}/manager",
            &manager,
            &ana,
            Some(json!({ "client_id": "studio", "client_secret": CLIENT_SECRET })),
        )
        .await;
    assert_eq!(put["managed_by"], "studio");
    h.call(
        PUT,
        "/v1/workspaces/{ws}/manager",
        &ws_path(&workspace, "/manager"),
        Auth::Bearer(&budi_token),
        Some(json!({ "client_id": "studio", "client_secret": CLIENT_SECRET })),
        403,
    )
    .await;
    let cleared = h.ok(DELETE, "/v1/workspaces/{ws}/manager", &manager, &ana, None).await;
    assert_eq!(cleared["managed_by"], Value::Null);
    let managed = "/v1/managed/workspaces/{ws}";
    h.call(
        DELETE,
        managed,
        &format!("/v1/managed/workspaces/{extra_id}"),
        Auth::Basic("studio", CLIENT_SECRET),
        None,
        403,
    )
    .await;
    h.call(DELETE, managed, &format!("/v1/managed/workspaces/{extra_id}"), Auth::Basic("studio", "wrong"), None, 401)
        .await;
    h.call(DELETE, managed, &format!("/v1/managed/workspaces/{extra_id}"), Auth::None, None, 401).await;
    h.ok(
        PUT,
        "/v1/workspaces/{ws}/manager",
        &manager,
        &ana,
        Some(json!({ "client_id": "studio", "client_secret": CLIENT_SECRET })),
    )
    .await;
    h.call(
        DELETE,
        managed,
        &format!("/v1/managed/workspaces/{extra_id}"),
        Auth::Basic("studio", CLIENT_SECRET),
        None,
        200,
    )
    .await;
    h.call(
        DELETE,
        managed,
        &format!("/v1/managed/workspaces/{extra_id}"),
        Auth::Basic("studio", CLIENT_SECRET),
        None,
        404,
    )
    .await;

    // ---- the end of things
    h.call(
        DELETE,
        "/v1/workspaces/{ws}/members/{account}",
        &ws_path(&workspace, &format!("/members/{budi_id}")),
        Auth::Bearer(&budi_token),
        None,
        200,
    )
    .await;
    h.call(
        DELETE,
        "/v1/workspaces/{ws}/projects/{project}",
        &ws_path(&workspace, &format!("/projects/{project}")),
        Auth::Bearer(&citra_token),
        None,
        403,
    )
    .await;
    h.ok(
        DELETE,
        "/v1/workspaces/{ws}/projects/{project}",
        &ws_path(&workspace, &format!("/projects/{project}")),
        &ana,
        None,
    )
    .await;
    h.call(
        DELETE,
        "/v1/workspaces/{ws}/projects/{project}",
        &ws_path(&workspace, &format!("/projects/{project}")),
        Auth::Bearer(&ana),
        None,
        404,
    )
    .await;
    h.call(DELETE, "/v1/workspaces/{ws}", &ws_path(&workspace, ""), Auth::Bearer(&citra_token), None, 403).await;
    h.ok(DELETE, "/v1/workspaces/{ws}", &ws_path(&workspace, ""), &ana, None).await;
    h.call(DELETE, "/v1/workspaces/{ws}", &ws_path(&workspace, ""), Auth::Bearer(&ana), None, 404).await;
    let out = h
        .call(
            POST,
            "/v1/auth/logout",
            "/v1/auth/logout",
            Auth::None,
            Some(json!({ "refresh_token": ana_refresh })),
            200,
        )
        .await;
    assert_eq!(out["signed_out"], true);
    h.call(POST, "/v1/auth/logout", "/v1/auth/logout", Auth::None, Some(json!({})), 400).await;

    // ---- every error is JSON: an unknown route, a wrong method, a body that is not JSON
    let error = validator(&h.spec, &h.spec["components"]["schemas"]["Error"]);
    for (label, request, want) in [
        ("unknown route", Request::get("/v1/nothing").body(Body::empty()).unwrap(), 404),
        ("wrong method", Request::delete("/v1/me").body(Body::empty()).unwrap(), 405),
        (
            "not JSON",
            Request::post("/v1/invites/preview")
                .header("content-type", "application/json")
                .body(Body::from("{not json"))
                .unwrap(),
            400,
        ),
        ("no content type", Request::post("/v1/auth/logout").body(Body::from("[]")).unwrap(), 400),
    ] {
        let (status, bytes) = h.raw(request).await;
        assert_eq!(status, want, "{label}: {}", String::from_utf8_lossy(&bytes));
        let body: Value =
            serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{label}: the answer is not JSON: {e}"));
        let errors: Vec<String> = error.iter_errors(&body).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{label}: {errors:?}");
    }

    // ---- too many attempts: 429
    let mut limited = false;
    for _ in 0..60 {
        let (status, _) = h
            .raw(
                Request::post("/v1/invites/preview")
                    .header("x-forwarded-for", "192.0.2.1")
                    .header("content-type", "application/json")
                    .body(Body::from(json!({ "code": "x" }).to_string()))
                    .unwrap(),
            )
            .await;
        if status == 429 {
            limited = true;
            break;
        }
    }
    assert!(limited, "attempts are limited per address");
    let (status, bytes) = h
        .raw(
            Request::post("/v1/invites/preview")
                .header("x-forwarded-for", "192.0.2.1")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "code": "x" }).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(status, 429);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"]["code"], "rate_limited");
    h.seen.insert(("POST".into(), "/v1/invites/preview".into(), 429));

    // ---- every operation of the spec was reached, and its success was seen
    let mut missed = Vec::new();
    for (path, item) in h.spec["paths"].as_object().unwrap() {
        for method in item.as_object().unwrap().keys() {
            let method = method.to_uppercase();
            let statuses: Vec<u16> =
                h.seen.iter().filter(|(m, p, _)| *m == method && p == path).map(|(_, _, s)| *s).collect();
            if !statuses.iter().any(|status| *status < 300) {
                missed.push(format!("{method} {path}: seen {statuses:?}, no success"));
            }
        }
    }
    let _ = stop.send(());
    let _ = std::fs::remove_dir_all(&dir);
    assert!(missed.is_empty(), "operations of the spec that this scenario does not prove:\n{}", missed.join("\n"));
}
