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
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = format!("http://127.0.0.1:{}", tcp.local_addr().unwrap().port());
    let base = public_origin.map_or_else(|| local.clone(), str::to_owned);
    let yaml = format!(
        "mode: hosted\npublic_url: {base}/collab\ndata_dir: {data}\nauth:\n  providers:\n    - {{id: test, issuer: '{issuer}', client_id: collab}}\n  web_clients:\n    - {{id: {CLIENT}, redirect_uris: ['{WEB_REDIRECT}'], return_urls: ['{RETURN_URL}'], secret_sha256: {hash}}}\n",
        data = temp_dir("app").display(),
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
    let html = shown.text().await.unwrap();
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
