//! Sign in of a web app (a confidential client in `auth.web_clients`), with the
//! server's router mounted under `/collab` inside another app's axum server,
//! against a fake identity provider on a loopback port. Also the invite page
//! (`/join`), which signs in and redeems an invite in the browser.

#![cfg(all(feature = "server", feature = "client"))]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::extract::State;
use axum::routing::{get, post};
use futures::future::BoxFuture;
use graphrt_collab::client::{Api, ClientError, Pkce};
use graphrt_collab::server::{CollabConfig, Options, Server};
use graphrt_console::oidc::{Claims, IdTokenVerifier, VerifierSource};
use serde_json::{Value, json};

const CLIENT: &str = "team-studio";
const SECRET: &str = "a-long-random-client-secret";
const WEB_REDIRECT: &str = "https://team.studio.example.com/auth/callback";
const RETURN_URL: &str = "https://team.studio.example.com/";

fn temp_dir(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("graphrt-collab-web-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The fake provider: its ID token is the claims as JSON text, and it signs
/// in whoever asks with the nonce of the last authorization request.
#[derive(Clone, Default)]
struct Idp {
    issuer: Arc<Mutex<String>>,
    nonce: Arc<Mutex<String>>,
}

async fn discovery(State(idp): State<Idp>) -> Json<Value> {
    let issuer = idp.issuer.lock().unwrap().clone();
    Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{issuer}/token"),
        "jwks_uri": format!("{issuer}/jwks"),
    }))
}

async fn idp_token(State(idp): State<Idp>) -> Json<Value> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let claims = json!({
        "iss": idp.issuer.lock().unwrap().clone(),
        "aud": "collab",
        "sub": "person-1",
        "email": "ana@team.example.com",
        "email_verified": true,
        "name": "Ana",
        "iat": now,
        "exp": now + 300,
        "nonce": idp.nonce.lock().unwrap().clone(),
    });
    Json(json!({ "id_token": claims.to_string(), "token_type": "Bearer" }))
}

#[derive(Debug)]
struct JsonVerifier;

impl IdTokenVerifier for JsonVerifier {
    fn verify<'a>(&'a self, token: &'a str) -> BoxFuture<'a, Result<Claims, String>> {
        Box::pin(async move { serde_json::from_str(token).map_err(|error| error.to_string()) })
    }
}

impl VerifierSource for JsonVerifier {
    fn connect<'a>(&'a self, _jwks_uri: &'a str) -> BoxFuture<'a, Result<Arc<dyn IdTokenVerifier>, String>> {
        Box::pin(async { Ok(Arc::new(JsonVerifier) as Arc<dyn IdTokenVerifier>) })
    }
}

async fn start_idp() -> Idp {
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let idp = Idp::default();
    *idp.issuer.lock().unwrap() = format!("http://127.0.0.1:{}", tcp.local_addr().unwrap().port());
    let app = axum::Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/token", post(idp_token))
        .with_state(idp.clone());
    tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    idp
}

fn sha256_hex(text: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// An app of its own (one route) with the collaboration server mounted at `/collab`.
async fn start_app(idp: &Idp) -> (String, Arc<Server>) {
    start_app_at(idp, None).await
}

/// [`start_app`], with a public origin other than the loopback address it listens on
/// (as behind a proxy).
async fn start_app_at(idp: &Idp, public_origin: Option<&str>) -> (String, Arc<Server>) {
    start_app_in(idp, public_origin, &temp_dir("app"), &[]).await
}

/// [`start_app_at`] on the data folder `data`, with `adopted` as the workspaces the web client
/// manages by config.
async fn start_app_in(
    idp: &Idp,
    public_origin: Option<&str>,
    data: &std::path::Path,
    adopted: &[&str],
) -> (String, Arc<Server>) {
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = format!("http://127.0.0.1:{}", tcp.local_addr().unwrap().port());
    let base = public_origin.map_or_else(|| local.clone(), str::to_owned);
    let yaml = format!(
        "mode: hosted\npublic_url: {base}/collab\ndata_dir: {data}\nauth:\n  providers:\n    - {{id: test, issuer: '{issuer}', client_id: collab}}\n  web_clients:\n    - {{id: {CLIENT}, redirect_uris: ['{WEB_REDIRECT}'], return_urls: ['{RETURN_URL}'], secret_sha256: {hash}, adopted_workspaces: [{adopted}]}}\n",
        data = data.display(),
        adopted = adopted.join(", "),
        issuer = idp.issuer.lock().unwrap(),
        hash = sha256_hex(SECRET),
    );
    let config: CollabConfig = graphrt_core::yaml::from_str(&yaml, true).unwrap();
    let server = Server::open(Options {
        config,
        signing_key: None,
        secrets_key: None,
        client_ids: Default::default(),
        client_secrets: Default::default(),
        verifiers: Some(Arc::new(JsonVerifier)),
    })
    .unwrap();
    graphrt_collab::server::http::start_housekeeping(&server);
    let app =
        axum::Router::new().route("/", get(|| async { "studio" })).merge(graphrt_collab::server::http::router(&server));
    tokio::spawn(async move {
        axum::serve(tcp, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
    });
    (local, server)
}

fn http() -> reqwest::Client {
    // ring stays the provider (a smaller binary than aws-lc-rs), though rustls
    // deprecates it for having no post-quantum key exchange.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap()
}

fn query_of(location: &str) -> std::collections::HashMap<String, String> {
    reqwest::Url::parse(location).unwrap().query_pairs().into_owned().collect()
}

/// Start a sign in at `/v1/auth/login`; the answer as is.
async fn login(collab: &str, redirect_uri: &str, client_id: Option<&str>, pkce: &Pkce) -> reqwest::Response {
    let mut params = vec![
        ("redirect_uri", redirect_uri),
        ("state", "studio-state"),
        ("code_challenge", pkce.challenge.as_str()),
        ("code_challenge_method", "S256"),
        ("device_name", "Graphrt Studio"),
    ];
    if let Some(id) = client_id {
        params.push(("client_id", id));
    }
    let url = reqwest::Url::parse_with_params(&format!("{collab}/v1/auth/login"), params).unwrap();
    http().get(url).send().await.unwrap()
}

/// A whole sign in through the provider: the code the web app receives.
async fn sign_in(collab: &str, idp: &Idp, pkce: &Pkce) -> String {
    sign_in_to(collab, idp, pkce, WEB_REDIRECT, Some(CLIENT)).await
}

/// A whole sign in through the provider, back to `redirect_uri`.
async fn sign_in_to(collab: &str, idp: &Idp, pkce: &Pkce, redirect_uri: &str, client_id: Option<&str>) -> String {
    let started = login(collab, redirect_uri, client_id, pkce).await;
    assert_eq!(started.status().as_u16(), 303, "{:?}", started.text().await);
    let at_provider = query_of(started.headers()["location"].to_str().unwrap());
    *idp.nonce.lock().unwrap() = at_provider["nonce"].clone();
    let callback = reqwest::Url::parse_with_params(
        &format!("{collab}/v1/auth/callback"),
        [("code", "provider-code"), ("state", at_provider["state"].as_str())],
    )
    .unwrap();
    let back = http().get(callback).send().await.unwrap();
    assert_eq!(back.status().as_u16(), 303);
    let location = back.headers()["location"].to_str().unwrap().to_owned();
    assert!(location.starts_with(&format!("{redirect_uri}?")), "{location}");
    let params = query_of(&location);
    assert_eq!(params["state"], "studio-state");
    assert!(!params.contains_key("error"), "{location}");
    params["code"].clone()
}

fn status(error: &ClientError) -> u16 {
    match error {
        ClientError::Http { status, .. } => *status,
        other => panic!("expected an HTTP error, got {other}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_web_app_signs_in_through_the_mounted_server() {
    let idp = start_idp().await;
    let (base, _server) = start_app(&idp).await;
    let collab = format!("{base}/collab");
    let api = Api::new(&collab).unwrap();

    // Mounted under the prefix, next to the app's own routes.
    assert_eq!(http().get(&base).send().await.unwrap().text().await.unwrap(), "studio");
    assert_eq!(api.info().await.unwrap().server, "graphrt-collab");
    assert_eq!(http().get(format!("{base}/v1/info")).send().await.unwrap().status().as_u16(), 404);

    // Only registered web addresses (exactly), loopback apps as before.
    let pkce = Pkce::new().unwrap();
    for (uri, client) in [
        ("https://evil.example.com/auth/callback", None),
        ("https://team.studio.example.com/auth/callback/", None),
        ("https://team.studio.example.com/auth/callback?x=1", None),
        (WEB_REDIRECT, Some("another-client")),
    ] {
        assert_eq!(login(&collab, uri, client, &pkce).await.status().as_u16(), 400, "{uri} {client:?}");
    }
    assert_eq!(login(&collab, "http://127.0.0.1:53111/callback", None, &pkce).await.status().as_u16(), 303);

    // A web app's code needs its client secret: without it, or a wrong one, it is
    // refused (and used up).
    let code = sign_in(&collab, &idp, &pkce).await;
    assert_eq!(status(&api.exchange_code(&code, &pkce, WEB_REDIRECT).await.unwrap_err()), 401);
    let code = sign_in(&collab, &idp, &pkce).await;
    let wrong = api.exchange_web_code(&code, &pkce, WEB_REDIRECT, CLIENT, "not-the-secret").await;
    assert_eq!(status(&wrong.unwrap_err()), 401);
    let code = sign_in(&collab, &idp, &pkce).await;
    let other_id = api.exchange_web_code(&code, &pkce, WEB_REDIRECT, "another-client", SECRET).await;
    assert_eq!(status(&other_id.unwrap_err()), 401);

    // With it, tokens like a desktop sign in gets; the code works once.
    let code = sign_in(&collab, &idp, &pkce).await;
    let tokens = api.exchange_web_code(&code, &pkce, WEB_REDIRECT, CLIENT, SECRET).await.unwrap();
    assert_eq!(tokens.account["email"], "ana@team.example.com");
    let me = api.get(&tokens.access_token, "/v1/me").await.unwrap();
    assert_eq!(me["account"]["name"], "Ana", "{me}");
    assert_eq!(me["sign_ins"][0]["device"], "Graphrt Studio", "{me}");
    let again = api.exchange_web_code(&code, &pkce, WEB_REDIRECT, CLIENT, SECRET).await;
    assert_eq!(status(&again.unwrap_err()), 401);
    let refreshed = api.refresh(&tokens.refresh_token).await.unwrap();
    assert_ne!(refreshed.refresh_token, tokens.refresh_token);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_invite_page_signs_in_and_redeems_in_the_browser() {
    let idp = start_idp().await;
    // Public at an https address (not loopback): only the page itself is let in.
    let public = "https://collab.team.example.com/collab";
    let (base, server) = start_app_at(&idp, Some("https://collab.team.example.com")).await;
    let collab = format!("{base}/collab");
    let page = format!("{public}/join");
    let api = Api::new(&collab).unwrap();

    // The page and its script, with a registered way back to the app.
    let url = reqwest::Url::parse_with_params(&format!("{collab}/join"), [("return_to", RETURN_URL)]).unwrap();
    let shown = http().get(url).send().await.unwrap();
    assert_eq!(shown.status().as_u16(), 200);
    let policy = shown.headers()["content-security-policy"].to_str().unwrap().to_owned();
    assert!(policy.contains("script-src 'self'") && policy.contains("connect-src 'self'"), "{policy}");
    assert_eq!(
        policy,
        "default-src 'none'; script-src 'self'; connect-src 'self'; style-src 'unsafe-inline'; \
base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    );
    // The address holds the invite: no referrer, also not to the links of the hosted server.
    assert_eq!(shown.headers()["referrer-policy"], "no-referrer");
    assert_eq!(shown.headers()["x-frame-options"], "DENY");
    assert_eq!(shown.headers()["cache-control"], "no-store");
    let html = shown.text().await.unwrap();
    assert!(
        html.contains(
            "<a href=\"https://graphrt.com/privacy/\" target=\"_blank\" rel=\"noopener noreferrer\">Privacy policy</a>"
        ),
        "{html}"
    );
    assert!(html.contains(&format!("data-return-to=\"{RETURN_URL}\"")), "{html}");
    assert!(html.contains(&format!("data-page=\"{page}\"")), "{html}");
    assert!(html.contains(&format!("src=\"{public}/join.js\"")), "{html}");
    // Styled inline (the policy allows no other style source), with the Graphrt mark and no outside asset.
    assert!(
        html.contains("<style>") && html.contains("prefers-color-scheme:dark") && html.contains("#2DD4BF"),
        "{html}"
    );
    assert!(
        html.contains("<details id=\"desktop\">") && !html.contains("{style}") && !html.contains("{logo}"),
        "{html}"
    );
    let script = http().get(format!("{collab}/join.js")).send().await.unwrap();
    assert_eq!(script.status().as_u16(), 200);
    assert!(script.headers()["content-type"].to_str().unwrap().starts_with("text/javascript"));
    assert!(script.text().await.unwrap().contains("/v1/invites/redeem"));
    assert_eq!(http().get(format!("{collab}/join")).send().await.unwrap().status().as_u16(), 200);

    // Not an open redirect: only a registered return URL, exactly.
    for other in [
        "https://evil.example.com/",
        "https://team.studio.example.com",
        "https://team.studio.example.com/x",
        WEB_REDIRECT,
    ] {
        let url = reqwest::Url::parse_with_params(&format!("{collab}/join"), [("return_to", other)]).unwrap();
        let refused = http().get(url).send().await.unwrap();
        assert_eq!(refused.status().as_u16(), 400, "{other}");
        let notice = refused.text().await.unwrap();
        assert!(!notice.contains(other), "{other}");
        assert!(
            notice.contains("<style>") && notice.contains("<svg") && notice.contains("<code>return_to</code>"),
            "{notice}"
        );
    }

    // The page signs in like a loopback app: back to itself exactly, no client secret.
    let pkce = Pkce::new().unwrap();
    for other in
        [format!("{page}?x=1"), format!("{page}/"), format!("{public}/joinx"), "https://evil.example.com/join".into()]
    {
        assert_eq!(login(&collab, &other, None, &pkce).await.status().as_u16(), 400, "{other}");
    }
    let code = sign_in_to(&collab, &idp, &pkce, &page, None).await;
    assert_eq!(status(&api.exchange_code(&code, &pkce, WEB_REDIRECT).await.unwrap_err()), 401);
    let code = sign_in_to(&collab, &idp, &pkce, &page, None).await;
    let tokens = api.exchange_code(&code, &pkce, &page).await.unwrap();
    assert_eq!(tokens.account["email"], "ana@team.example.com");

    // Redeem as Desktop does: Ana joins, and the same code again is refused.
    let (ws, invite) = server.bootstrap_invite("Team", graphrt_console::Role::Operator, None, 24).unwrap();
    let link = server.invite_link(&invite);
    assert!(api.preview_invite(&link).await.unwrap()["workspace"]["name"] == "Team");
    let joined = api.redeem_invite(&link, Some(&tokens.access_token), None, "Invite page").await.unwrap();
    assert_eq!(joined.workspace["id"], ws.as_str());
    let workspaces = api.get(&tokens.access_token, "/v1/workspaces").await.unwrap();
    assert!(workspaces.to_string().contains(&ws), "{workspaces}");
    let again = api.redeem_invite(&invite, Some(&tokens.access_token), None, "Invite page").await;
    assert_eq!(status(&again.unwrap_err()), 404);

    // An invite for another email address is refused, and stays usable.
    let (_, for_budi) = server
        .bootstrap_invite("Other", graphrt_console::Role::Viewer, Some("budi@team.example.com".into()), 24)
        .unwrap();
    let wrong = api.redeem_invite(&for_budi, Some(&tokens.access_token), None, "Invite page").await;
    assert_eq!(status(&wrong.unwrap_err()), 403);
    assert_eq!(api.preview_invite(&for_budi).await.unwrap()["email"], "budi@team.example.com");

    // The page signs the browser out once joined.
    api.logout(&tokens.refresh_token).await.unwrap();
    assert!(api.refresh(&tokens.refresh_token).await.is_err());
}

/// `DELETE /v1/managed/workspaces/{ws}` as the web client with `secret` (none: no credentials).
async fn delete_as_client(collab: &str, workspace: &str, client: &str, secret: Option<&str>) -> u16 {
    let mut request = http().delete(format!("{collab}/v1/managed/workspaces/{workspace}"));
    if let Some(secret) = secret {
        request = request.basic_auth(client, Some(secret));
    }
    request.send().await.unwrap().status().as_u16()
}

/// The ids of the workspaces of the holder of `access`.
async fn workspaces_of(api: &Api, access: &str) -> Vec<String> {
    let listed = api.get(access, "/v1/workspaces").await.unwrap();
    listed["workspaces"].as_array().unwrap().iter().map(|w| w["id"].as_str().unwrap().to_owned()).collect()
}

/// Signs Ana in through the web client: her access token.
async fn access_of_ana(api: &Api, collab: &str, idp: &Idp) -> String {
    let pkce = Pkce::new().unwrap();
    let code = sign_in(collab, idp, &pkce).await;
    api.exchange_web_code(&code, &pkce, WEB_REDIRECT, CLIENT, SECRET).await.unwrap().access_token
}

/// A server with Ana signed in and the workspaces `names` of hers: the address, her API and
/// access token, and the workspace ids. (Each test has a server of its own: client credentials
/// are counted against the sign in attempts of an address.)
async fn ana_with(names: &[&str]) -> (String, Arc<Server>, Api, String, Vec<String>) {
    let idp = start_idp().await;
    let (base, server) = start_app(&idp).await;
    let collab = format!("{base}/collab");
    let api = Api::new(&collab).unwrap();
    let access = access_of_ana(&api, &collab, &idp).await;
    let mut ids = Vec::new();
    for name in names {
        let made = api.post(&access, "/v1/workspaces", &json!({ "name": name })).await.unwrap();
        ids.push(made["id"].as_str().unwrap().to_owned());
    }
    (collab, server, api, access, ids)
}

fn manager(workspace: &str) -> String {
    format!("/v1/workspaces/{workspace}/manager")
}

fn client_credentials() -> Value {
    json!({ "client_id": CLIENT, "client_secret": SECRET })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_web_client_deletes_only_the_workspaces_put_under_it() {
    let (collab, server, api, access, ids) = ana_with(&["Team", "Other"]).await;
    let (team, other) = (ids[0].clone(), ids[1].clone());

    // Nothing is under the client yet: its secret alone deletes nothing.
    assert_eq!(delete_as_client(&collab, &team, CLIENT, Some(SECRET)).await, 403);
    assert!(workspaces_of(&api, &access).await.contains(&team));

    // An owner puts one workspace under the client, which then deletes that one and no other.
    let put = api.put(&access, &manager(&team), &client_credentials()).await.unwrap();
    assert_eq!(put["managed_by"], CLIENT);
    let shown = api.get(&access, &format!("/v1/workspaces/{team}")).await.unwrap();
    assert_eq!(shown["managed_by"], CLIENT, "{shown}");
    assert_eq!(delete_as_client(&collab, &other, CLIENT, Some(SECRET)).await, 403);
    assert_eq!(workspaces_of(&api, &access).await.len(), 2);
    let folder = server.config().data_dir.join("workspaces").join(&team);
    assert!(folder.is_dir(), "{}", folder.display());

    assert_eq!(delete_as_client(&collab, &team, CLIENT, Some(SECRET)).await, 200);
    assert!(!folder.exists(), "{}", folder.display());
    assert_eq!(workspaces_of(&api, &access).await, std::slice::from_ref(&other), "the other workspace is untouched");
    // Asked again it is gone, which the app can tell from "not mine".
    assert_eq!(delete_as_client(&collab, &team, CLIENT, Some(SECRET)).await, 404);

    // An owner takes a workspace back, and the client cannot delete it any more.
    api.put(&access, &manager(&other), &client_credentials()).await.unwrap();
    let cleared = api.delete(&access, &manager(&other)).await.unwrap();
    assert_eq!(cleared["managed_by"], Value::Null);
    assert_eq!(delete_as_client(&collab, &other, CLIENT, Some(SECRET)).await, 403);
    assert_eq!(workspaces_of(&api, &access).await, [other]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workspace_is_managed_and_deleted_only_with_the_clients_own_secret() {
    let (collab, _server, api, access, ids) = ana_with(&["Team"]).await;
    let team = ids[0].clone();

    // Only an owner with the client's own secret puts a workspace under it.
    for (id, secret) in [(CLIENT, "not-the-secret"), ("another-client", SECRET), ("", "")] {
        let refused = api.put(&access, &manager(&team), &json!({ "client_id": id, "client_secret": secret })).await;
        assert_eq!(status(&refused.unwrap_err()), 401, "{id}");
    }
    let signed_out =
        http().put(format!("{collab}{}", manager(&team))).json(&client_credentials()).send().await.unwrap();
    assert_eq!(signed_out.status().as_u16(), 401);
    let untouched = api.get(&access, &format!("/v1/workspaces/{team}")).await.unwrap();
    assert_eq!(untouched["managed_by"], Value::Null, "{untouched}");

    // Under the client, it is still deleted by nobody else: not without the secret, with a wrong
    // one, as another client, or with a person's token.
    api.put(&access, &manager(&team), &client_credentials()).await.unwrap();
    assert_eq!(delete_as_client(&collab, &team, CLIENT, None).await, 401);
    assert_eq!(delete_as_client(&collab, &team, CLIENT, Some("not-the-secret")).await, 401);
    assert_eq!(delete_as_client(&collab, &team, "another-client", Some(SECRET)).await, 401);
    let with_token =
        http().delete(format!("{collab}/v1/managed/workspaces/{team}")).bearer_auth(&access).send().await.unwrap();
    assert_eq!(with_token.status().as_u16(), 401, "a person's token is not a client");
    assert_eq!(workspaces_of(&api, &access).await, [team]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_web_client_is_told_that_a_workspace_does_not_exist() {
    let (collab, _server, api, access, ids) = ana_with(&["Team"]).await;
    api.put(&access, &manager(&ids[0]), &client_credentials()).await.unwrap();
    for unknown in ["ws_000000000000000000000000", "ws_..", "nope", "%2e%2e"] {
        assert_eq!(delete_as_client(&collab, unknown, CLIENT, Some(SECRET)).await, 404, "{unknown}");
    }
    assert_eq!(workspaces_of(&api, &access).await, ids);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_web_client_deletes_the_workspaces_the_config_adopts_for_it() {
    let idp = start_idp().await;
    let data = temp_dir("adopted");
    // Two workspaces made before the server knew of managers.
    let (old, kept) = {
        let (base, server) = start_app_in(&idp, None, &data, &[]).await;
        let collab = format!("{base}/collab");
        let api = Api::new(&collab).unwrap();
        let access = access_of_ana(&api, &collab, &idp).await;
        let old = api.post(&access, "/v1/workspaces", &json!({ "name": "Old" })).await.unwrap();
        let kept = api.post(&access, "/v1/workspaces", &json!({ "name": "Kept" })).await.unwrap();
        server.shutdown();
        (old["id"].as_str().unwrap().to_owned(), kept["id"].as_str().unwrap().to_owned())
    };
    // The config names one of them for the client: that one it deletes, the other it does not.
    let (base, _server) = start_app_in(&idp, None, &data, &[&old]).await;
    let collab = format!("{base}/collab");
    let api = Api::new(&collab).unwrap();
    let access = access_of_ana(&api, &collab, &idp).await;
    assert_eq!(workspaces_of(&api, &access).await.len(), 2);
    assert_eq!(delete_as_client(&collab, &kept, CLIENT, Some(SECRET)).await, 403);
    assert_eq!(delete_as_client(&collab, &old, CLIENT, Some("not-the-secret")).await, 401);
    assert_eq!(delete_as_client(&collab, &old, CLIENT, Some(SECRET)).await, 200);
    assert_eq!(workspaces_of(&api, &access).await, [kept]);
}
