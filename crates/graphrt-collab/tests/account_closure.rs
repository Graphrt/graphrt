//! Closing accounts and teams (item 675): the operator disables, enables and deletes accounts
//! through the admin API without a restart, and billing is told (closures), also when it is down
//! for a while or the server restarts in between. A fake billing on a loopback port answers as
//! the closures contract (version 2) says.

#![cfg(all(feature = "server", feature = "client"))]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use futures::future::BoxFuture;
use graphrt_collab::client::{Api, Pkce};
use graphrt_collab::server::admin::{Signed, sign};
use graphrt_collab::server::{CollabConfig, Options, Server, ServiceKeys};
use graphrt_console::Role;
use graphrt_console::oidc::{Claims, IdTokenVerifier, VerifierSource};
use serde_json::{Value, json};

const OPS_KEY: &str = "an-admin-key-of-at-least-32-characters-ops1";
const HQ_KEY: &str = "an-admin-key-of-at-least-32-characters-hq01";
const ACTOR: &str = "ops@graphrt.example";
const BILLING_TOKEN: &str = "billing-closures-token-for-tests";

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

fn temp_dir(name: &str) -> PathBuf {
    graphrt_core::private_fs::create_fresh_temp_dir(&format!("graphrt-collab-closure-{name}")).unwrap()
}

fn http() -> reqwest::Client {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap()
}

// ---------------------------------------------------------------- a fake billing

/// How the fake billing answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Answer,
    Down,
    Conflict,
    /// Billing's own 401: it did nothing (a wrong token).
    WrongToken,
    /// A 400 of something in between (an HTML page), not billing's answer.
    ProxyBadRequest,
    /// Billing closes the owner, then answers after the client gave up.
    SlowCommit,
    /// Billing refuses the request as it is (400 invalid_request).
    Invalid,
    /// Too many calls (the edge's 429, with a pause of one second).
    TooMany,
}

#[derive(Clone)]
struct Billing {
    mode: Arc<Mutex<Mode>>,
    /// Every request: the authorization header, the idempotency key and the body.
    calls: Arc<Mutex<Vec<(String, String, Value)>>>,
    url: String,
}

impl Billing {
    fn set(&self, mode: Mode) {
        *self.mode.lock().unwrap() = mode;
    }

    fn calls(&self) -> Vec<(String, String, Value)> {
        self.calls.lock().unwrap().clone()
    }
}

async fn closures(
    State(billing): State<Billing>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> axum::response::Response {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    billing.calls.lock().unwrap().push((header("authorization"), header("idempotency-key"), body.clone()));
    let mode = *billing.mode.lock().unwrap();
    match mode {
        Mode::Invalid => {
            (StatusCode::BAD_REQUEST, Json(json!({ "error": { "code": "invalid_request", "message": "owner_id" } })))
                .into_response()
        }
        Mode::TooMany => (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "1")], "<html>429 Too Many Requests</html>")
            .into_response(),
        Mode::WrongToken => {
            (StatusCode::UNAUTHORIZED, Json(json!({ "error": { "code": "unauthorized", "message": "wrong token" } })))
                .into_response()
        }
        Mode::ProxyBadRequest => (StatusCode::BAD_REQUEST, "<html><body>400 Bad Request</body></html>").into_response(),
        Mode::SlowCommit => {
            tokio::time::sleep(Duration::from_secs(4)).await;
            (StatusCode::GATEWAY_TIMEOUT, "too late").into_response()
        }
        Mode::Down => {
            (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "error": { "code": "unavailable" } }))).into_response()
        }
        Mode::Conflict => (
            StatusCode::CONFLICT,
            Json(json!({ "error": { "code": "owner_deleted", "message": "this owner was deleted" } })),
        )
            .into_response(),
        Mode::Answer => {
            let account = body["owner_kind"] == "account";
            Json(json!({
                "owner_kind": body["owner_kind"],
                "owner_id": body["owner_id"],
                "action": body["action"],
                "closed_at": "2026-12-24T10:00:00Z",
                "revoked_api_keys": 2,
                "deleted_provider_keys": 1,
                "known_owner": true,
                "a_field_of_a_newer_billing": "kept",
                "wallets": [{
                    "id": "wal_1", "status": "frozen",
                    "remaining_topup_micro": 50_000_000_000_i64, "remaining_grant_micro": 0,
                    "remaining_trial_micro": 0, "held_micro": 0, "pending_topups": 1
                }, {
                    "id": "wal_2", "status": "frozen",
                    "remaining_topup_micro": null, "has_transfers_in": null, "needs_manual_review": "the ledger was not read in time",
                    "remaining_grant_micro": 0, "remaining_trial_micro": 0, "held_micro": 0
                }],
                "untouched_team_keys": if account { json!([{ "team_id": "ws_team", "live_keys": 1 }]) } else { json!([]) },
            }))
            .into_response()
        }
    }
}

async fn start_billing(mode: Mode) -> Billing {
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let billing = Billing {
        mode: Arc::new(Mutex::new(mode)),
        calls: Arc::new(Mutex::new(Vec::new())),
        url: format!("http://127.0.0.1:{}", tcp.local_addr().unwrap().port()),
    };
    let app = axum::Router::new().route("/v1/service/closures", post(closures)).with_state(billing.clone());
    tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    billing
}

// ---------------------------------------------------------------- a fake identity provider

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
    let claims = json!({
        "iss": idp.issuer.lock().unwrap().clone(),
        "aud": "collab",
        "sub": "google-person-1",
        "email": "ana@team.example.com",
        "email_verified": true,
        "name": "Ana",
        "iat": now(),
        "exp": now() + 300,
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

// ---------------------------------------------------------------- the server

struct World {
    url: String,
    server: Arc<Server>,
    dir: PathBuf,
    _stop: tokio::sync::oneshot::Sender<()>,
}

struct Setup<'a> {
    billing: Option<&'a Billing>,
    idp: Option<&'a Idp>,
    dir: Option<&'a Path>,
}

async fn start(setup: Setup<'_>) -> World {
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = tcp.local_addr().unwrap().port();
    let dir = setup.dir.map_or_else(|| temp_dir("data"), Path::to_path_buf);
    let mut yaml = format!(
        "mode: hosted\npublic_url: http://127.0.0.1:{port}\ndata_dir: {}\nlimits: {{ requests_per_minute: 6000, messages_per_second: 500 }}\n\
admin:\n  clients:\n    - {{ id: ops, key_env: OPS_KEY, access: close }}\n    - {{ id: hq, key_env: HQ_KEY }}\n",
        dir.display()
    );
    match setup.idp {
        Some(idp) => yaml.push_str(&format!(
            "auth:\n  invite_accounts: true\n  providers:\n    - {{id: google, issuer: '{}', client_id: collab}}\n",
            idp.issuer.lock().unwrap()
        )),
        None => yaml.push_str("auth: { invite_accounts: true }\n"),
    }
    if let Some(billing) = setup.billing {
        yaml.push_str(&format!("billing: {{ url: '{}', token_env: BILL, timeout_seconds: 2 }}\n", billing.url));
    }
    let config: CollabConfig = graphrt_core::yaml::from_str(&yaml, true).unwrap();
    let mut keys = ServiceKeys::default();
    keys.admin.insert("ops".into(), OPS_KEY.into());
    keys.admin.insert("hq".into(), HQ_KEY.into());
    keys.billing_token = setup.billing.map(|_| BILLING_TOKEN.to_owned());
    let options = Options {
        config,
        signing_key: Some("ab".repeat(32)),
        secrets_key: None,
        client_ids: Default::default(),
        client_secrets: Default::default(),
        verifiers: Some(Arc::new(JsonVerifier)),
    };
    let server = Server::open_with_keys(options, &keys).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let running = Arc::clone(&server);
    tokio::spawn(async move {
        graphrt_collab::server::http::serve_on(running, tcp, async {
            let _ = stopped.await;
        })
        .await
        .unwrap();
    });
    World { url: format!("http://127.0.0.1:{port}"), server, dir, _stop: stop }
}

/// A person who joined a team (a new workspace) with an owner invite.
struct Person {
    id: String,
    access: String,
    refresh: String,
    workspace: String,
}

impl World {
    fn api(&self) -> Api {
        Api::new(&self.url).unwrap()
    }

    async fn join(&self, team: &str, name: &str, role: Role) -> Person {
        let (workspace, code) = self.server.bootstrap_invite(team, role, None, 24).unwrap();
        let redeemed = self.api().redeem_invite(&code, None, Some(name), "laptop").await.unwrap();
        Person {
            id: redeemed.account["id"].as_str().unwrap().to_owned(),
            access: redeemed.access_token.unwrap(),
            refresh: redeemed.refresh_token.unwrap(),
            workspace,
        }
    }

    /// A signed admin request by client `client` (key `key`).
    async fn admin_as(
        &self,
        client: &str,
        key: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
        reason: &str,
    ) -> (u16, Value) {
        let bytes = body.map(|b| b.to_string()).unwrap_or_default();
        let mut signed = Signed {
            client: client.into(),
            timestamp: now().to_string(),
            actor: ACTOR.into(),
            request_id: format!("req-{}", now()),
            reason: reason.into(),
            signature: String::new(),
        };
        signed.signature = sign(key, &signed, method, path, bytes.as_bytes());
        let request = http()
            .request(method.parse().unwrap(), format!("{}{path}", self.url))
            .header("x-admin-client", &signed.client)
            .header("x-admin-timestamp", &signed.timestamp)
            .header("x-admin-actor", &signed.actor)
            .header("x-admin-request-id", &signed.request_id)
            .header("x-admin-reason", &signed.reason)
            .header("x-admin-signature", &signed.signature)
            .header("content-type", "application/json")
            .body(bytes);
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    async fn admin(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.admin_as("ops", OPS_KEY, method, path, body, "closed%20for%20item%20675").await
    }

    /// An action as the operator sends it. The test accounts are made by invites, so a disable
    /// says that the operator read it cannot be undone for them.
    async fn act(&self, account: &str, action: &str, confirm: &str) -> (u16, Value) {
        let body = if action == "disable" {
            json!({ "confirm": confirm, "final_for_invite_account": true })
        } else {
            json!({ "confirm": confirm })
        };
        self.admin("POST", &format!("/v1/admin/accounts/{account}/{action}"), Some(body)).await
    }

    async fn me(&self, access: &str) -> (u16, Value) {
        let response = http().get(format!("{}/v1/me", self.url)).bearer_auth(access).send().await.unwrap();
        let status = response.status().as_u16();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    async fn refresh(&self, refresh: &str) -> u16 {
        let response = http()
            .post(format!("{}/v1/auth/token", self.url))
            .json(&json!({ "grant_type": "refresh_token", "refresh_token": refresh }))
            .send()
            .await
            .unwrap();
        response.status().as_u16()
    }
}

async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// ---------------------------------------------------------------- disable

#[tokio::test]
async fn disabling_ends_a_live_sign_in_at_once_and_tells_billing() {
    let billing = start_billing(Mode::Answer).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    assert_eq!(world.me(&ana.access).await.0, 200);

    // A dry run changes nothing and says what would happen.
    let (status, plan) = world
        .admin(
            "POST",
            &format!("/v1/admin/accounts/{}/disable", ana.id),
            Some(json!({ "dry_run": true, "confirm": "Ana" })),
        )
        .await;
    assert_eq!(status, 200, "{plan}");
    assert_eq!(plan["confirm_matches"], true);
    assert_eq!(plan["would"]["end_sign_ins"], 1);
    assert_eq!(plan["would"]["tell_billing"], true);
    assert_eq!(world.me(&ana.access).await.0, 200, "the dry run changed nothing");
    assert!(billing.calls().is_empty());

    // The account id must come with its name or email.
    let (status, refused) = world.act(&ana.id, "disable", "Someone else").await;
    assert_eq!(status, 400, "{refused}");
    assert_eq!(world.me(&ana.access).await.0, 200);

    let (status, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(status, 200, "{done}");
    assert_eq!(done["changed"], true);
    assert_eq!(done["sign_ins_ended"], 1);
    assert_eq!(done["account"]["disabled"], true);
    assert_eq!(done["billing"]["state"], "done");
    assert_eq!(done["billing"]["billing"]["revoked_api_keys"], 2);
    assert_eq!(done["billing"]["billing"]["deleted_provider_keys"], 1);
    // Billing could not tell the paid amount of one wallet: the sum is unknown, never a number.
    assert_eq!(done["billing"]["paid_credit_at_most_micro"], Value::Null);
    assert_eq!(done["billing"]["billing"]["wallets"][1]["needs_manual_review"], "the ledger was not read in time");
    assert_eq!(done["billing"]["billing"]["wallets"][1]["has_transfers_in"], Value::Null, "null is kept, not known");
    assert_eq!(done["billing"]["billing"]["wallets"][0]["pending_topups"], 1, "unknown fields are shown");
    assert_eq!(done["billing"]["billing"]["a_field_of_a_newer_billing"], "kept");
    assert_eq!(done["billing"]["billing"]["known_owner"], true);
    assert_eq!(done["billing"]["billing"]["untouched_team_keys"][0]["team_id"], "ws_team");

    // The access token still has minutes left, and is refused anyway: also where billing checks
    // a token or a proof (GET /v1/me).
    assert_eq!(world.me(&ana.access).await.0, 401);
    // 401: an app (Graphrt Studio included) ends its sign in on it.
    assert_eq!(world.refresh(&ana.refresh).await, 401);

    // Billing got exactly the contract: the account id it keeps, the token, the reason and who.
    let calls = billing.calls();
    assert_eq!(calls.len(), 1);
    let (authorization, idempotency, body) = &calls[0];
    assert_eq!(authorization, &format!("Bearer {BILLING_TOKEN}"));
    assert!(idempotency.starts_with("clo_"), "{idempotency}");
    assert_eq!(
        body,
        &json!({
            "owner_kind": "account",
            "owner_id": ana.id,
            "action": "disable",
            "reason": "closed for item 675",
            "requested_by": ACTOR,
        })
    );

    // A second identical call changes nothing and sends nothing.
    let (status, again) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["changed"], false);
    assert_eq!(again["billing"]["state"], "done");
    assert_eq!(billing.calls().len(), 1);

    // The audit log has the operator's action and billing's answer.
    let audit = audit_text(&world.dir);
    assert!(audit.contains("admin.accounts.disable"), "{audit}");
    assert!(audit.contains("billing.closure"), "{audit}");
}

#[tokio::test]
async fn disabling_closes_an_open_sync_session() {
    use futures::StreamExt as _;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
    use tokio_tungstenite::tungstenite::protocol::Message;

    let world = start(Setup { billing: None, idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let api = world.api();
    let project = api
        .post(&ana.access, &format!("/v1/workspaces/{}/projects", ana.workspace), &json!({ "name": "Bot" }))
        .await
        .unwrap();
    let project = project["id"].as_str().unwrap().to_owned();
    let (scoped, _) = api.scoped_token(&ana.access, &ana.workspace).await.unwrap();
    let mut request = api.sync_url(&ana.workspace, &project).into_client_request().unwrap();
    request.headers_mut().insert("authorization", format!("Bearer {scoped}").parse().unwrap());
    request.headers_mut().insert("sec-websocket-protocol", "graphrt-collab.v1".parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    // The welcome arrives: the session is open.
    let first = tokio::time::timeout(Duration::from_secs(5), socket.next()).await.unwrap().unwrap().unwrap();
    assert!(matches!(first, Message::Binary(_)), "{first:?}");

    let (status, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(status, 200, "{done}");
    assert_eq!(done["sessions_closed"], 1);
    assert_eq!(done["billing"]["state"], "not_configured");
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(message) = socket.next().await {
            if let Ok(Message::Close(frame)) = message {
                return frame;
            }
        }
        None
    })
    .await
    .unwrap()
    .expect("a close frame");
    assert_eq!(u16::from(closed.code), 4000);
    assert_eq!(closed.reason.as_str(), "this account was disabled");

    // A new session with the same token is refused.
    let mut again = api.sync_url(&ana.workspace, &project).into_client_request().unwrap();
    again.headers_mut().insert("authorization", format!("Bearer {scoped}").parse().unwrap());
    again.headers_mut().insert("sec-websocket-protocol", "graphrt-collab.v1".parse().unwrap());
    assert!(tokio_tungstenite::connect_async(again).await.is_err());
}

#[tokio::test]
async fn a_disabled_account_cannot_sign_in_with_the_identity_provider() {
    let idp = start_idp().await;
    let world = start(Setup { billing: None, idp: Some(&idp), dir: None }).await;
    let redirect = "http://127.0.0.1:53111/callback";

    let sign_in = || async {
        let pkce = Pkce::new().unwrap();
        let url = reqwest::Url::parse_with_params(
            &format!("{}/v1/auth/login", world.url),
            [
                ("redirect_uri", redirect),
                ("state", "app-state"),
                ("code_challenge", pkce.challenge.as_str()),
                ("code_challenge_method", "S256"),
                ("provider", "google"),
            ],
        )
        .unwrap();
        let started = http().get(url).send().await.unwrap();
        assert_eq!(started.status().as_u16(), 303);
        let at_provider: std::collections::HashMap<String, String> =
            reqwest::Url::parse(started.headers()["location"].to_str().unwrap())
                .unwrap()
                .query_pairs()
                .into_owned()
                .collect();
        *idp.nonce.lock().unwrap() = at_provider["nonce"].clone();
        let callback = reqwest::Url::parse_with_params(
            &format!("{}/v1/auth/callback", world.url),
            [("code", "provider-code"), ("state", at_provider["state"].as_str())],
        )
        .unwrap();
        let back = http().get(callback).send().await.unwrap();
        assert_eq!(back.status().as_u16(), 303);
        let location = back.headers()["location"].to_str().unwrap().to_owned();
        reqwest::Url::parse(&location).unwrap().query_pairs().into_owned().collect::<std::collections::HashMap<_, _>>()
    };

    let first = sign_in().await;
    assert!(first.contains_key("code"), "{first:?}");
    let account = world.server.describe();
    assert!(account.contains("1 accounts"), "{account}");
    let (_, list) = world.admin("GET", "/v1/admin/accounts", None).await;
    let id = list["items"][0]["id"].as_str().unwrap().to_owned();

    let (status, done) = world.act(&id, "disable", "ANA@team.example.com").await;
    assert_eq!(status, 200, "the email matches in any case: {done}");
    let refused = sign_in().await;
    assert_eq!(refused.get("error").map(String::as_str), Some("access_denied"), "{refused:?}");
    assert_eq!(refused.get("error_description").map(String::as_str), Some("this account is disabled"));
    assert!(!refused.contains_key("code"));

    // Enabled again: the same person signs in to the same account.
    let (status, enabled) = world.act(&id, "enable", "Ana").await;
    assert_eq!(status, 200, "{enabled}");
    assert_eq!(enabled["billing"]["state"], "not_configured");
    let back = sign_in().await;
    assert!(back.contains_key("code"), "{back:?}");
}

// ---------------------------------------------------------------- delete

#[tokio::test]
async fn deleting_the_only_owner_of_a_team_is_refused_and_names_the_team() {
    let billing = start_billing(Mode::Answer).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;

    let (status, plan) =
        world.admin("POST", &format!("/v1/admin/accounts/{}/delete", ana.id), Some(json!({ "dry_run": true }))).await;
    assert_eq!(status, 200, "{plan}");
    assert_eq!(plan["would"]["refused_while_only_owner_of"][0]["id"], ana.workspace);
    assert_eq!(plan["would"]["refused_while_only_owner_of"][0]["name"], "Acme");
    assert!(plan["would"]["what_stays"].as_str().unwrap().contains("audit"));
    assert_eq!(plan["confirm_matches"], Value::Null);

    let (status, refused) = world.act(&ana.id, "delete", "Ana").await;
    assert_eq!(status, 409, "{refused}");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(message.contains("Acme") && message.contains(&ana.workspace), "{message}");
    assert_eq!(world.me(&ana.access).await.0, 200, "nothing changed");
    assert!(billing.calls().is_empty(), "billing was not told");
    let (_, list) = world.admin("GET", "/v1/admin/closures", None).await;
    assert!(list["items"].as_array().unwrap().is_empty(), "{list}");
}

#[tokio::test]
async fn deleting_an_account_removes_it_its_memberships_and_its_invites() {
    let billing = start_billing(Mode::Answer).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let owner = world.join("Acme", "Owen", Role::Owner).await;
    let (_, code) = world.server.bootstrap_invite("Acme", Role::Operator, None, 24).unwrap();
    let redeemed = world.api().redeem_invite(&code, None, Some("Bea"), "phone").await.unwrap();
    let bea = redeemed.account["id"].as_str().unwrap().to_owned();
    let bea_access = redeemed.access_token.unwrap();
    // An invite Bea made stays usable only as long as Bea is there. Operators cannot invite, so
    // Bea becomes an owner first.
    let api = world.api();
    let members = format!("/v1/workspaces/{}/members/{bea}", owner.workspace);
    api.put(&owner.access, &members, &json!({ "role": "owner" })).await.unwrap();
    let invites = format!("/v1/workspaces/{}/invites", owner.workspace);
    api.post(&bea_access, &invites, &json!({ "role": "viewer" })).await.unwrap();
    let made_by_bea =
        |list: &Value| list["invites"].as_array().unwrap().iter().filter(|i| i["created_by"] == bea.as_str()).count();
    assert_eq!(made_by_bea(&api.get(&owner.access, &invites).await.unwrap()), 1);

    let (status, done) = world.act(&bea, "delete", "Bea").await;
    assert_eq!(status, 200, "{done}");
    assert_eq!(done["left_workspaces"][0]["workspace"], owner.workspace);
    assert_eq!(done["left_workspaces"][0]["invites_removed"], 1);
    assert_eq!(done["billing"]["state"], "done");
    assert!(done["what_stays"].as_str().unwrap().contains("365 days"));
    assert_eq!(made_by_bea(&api.get(&owner.access, &invites).await.unwrap()), 0);
    let (_, team) = world.admin("GET", &format!("/v1/admin/workspaces/{}", owner.workspace), None).await;
    let still: Vec<&Value> =
        team["member_list"].as_array().unwrap().iter().filter(|m| m["id"] == bea.as_str()).collect();
    assert!(still.is_empty(), "{team}");
    assert_eq!(world.me(&bea_access).await.0, 401);
    assert_eq!(world.admin("GET", &format!("/v1/admin/accounts/{bea}"), None).await.0, 404);
    assert!(!world.dir.join("accounts").join(format!("{bea}.json")).exists());
    let calls = billing.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].2["owner_id"], bea);
    assert_eq!(calls[0].2["action"], "delete");
    // Deleted again: there is no such account.
    assert_eq!(world.act(&bea, "delete", "Bea").await.0, 404);
}

// ---------------------------------------------------------------- billing down, restarts, no billing

#[tokio::test]
async fn billing_down_keeps_the_closure_and_a_retry_sends_it() {
    let billing = start_billing(Mode::Down).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;

    let (status, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(status, 200, "{done}");
    assert_eq!(done["account"]["disabled"], true, "the account is closed here whatever billing says");
    assert_eq!(done["billing"]["state"], "pending");
    assert_eq!(done["billing"]["attempts"], 1);
    assert!(done["billing"]["last_error"].as_str().unwrap().contains("503"), "{done}");
    assert_eq!(world.me(&ana.access).await.0, 401);

    let (_, waiting) = world.admin("GET", "/v1/admin/closures?state=pending", None).await;
    assert_eq!(waiting["items"].as_array().unwrap().len(), 1);
    let id = waiting["items"][0]["id"].as_str().unwrap().to_owned();

    billing.set(Mode::Answer);
    let (status, sent) = world.admin("POST", "/v1/admin/closures/retry", Some(json!({}))).await;
    assert_eq!(status, 200, "{sent}");
    assert_eq!(sent["sent"][0]["state"], "done");
    assert_eq!(sent["sent"][0]["attempts"], 2);
    let (_, waiting) = world.admin("GET", "/v1/admin/closures?state=pending", None).await;
    assert!(waiting["items"].as_array().unwrap().is_empty());
    // Every send was the same closure: billing can tell it is one.
    let calls = billing.calls();
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|(_, key, _)| *key == id));
    assert_eq!(calls[0].2, calls[1].2);
}

#[tokio::test]
async fn a_waiting_closure_is_sent_after_a_restart() {
    let billing = start_billing(Mode::Down).await;
    let dir = temp_dir("restart");
    let ana_id = {
        let world = start(Setup { billing: Some(&billing), idp: None, dir: Some(&dir) }).await;
        let ana = world.join("Acme", "Ana", Role::Owner).await;
        let (status, done) = world.act(&ana.id, "disable", "Ana").await;
        assert_eq!(status, 200, "{done}");
        assert_eq!(done["billing"]["state"], "pending");
        world.server.shutdown();
        ana.id
    };
    billing.set(Mode::Answer);
    let world = start(Setup { billing: Some(&billing), idp: None, dir: Some(&dir) }).await;
    // The worker sends every waiting closure when the server starts.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let (_, list) = world.admin("GET", "/v1/admin/closures?state=done", None).await;
        if list["items"].as_array().is_some_and(|items| items.len() == 1) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the waiting closure was not sent: {list}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (_, account) = world.admin("GET", &format!("/v1/admin/accounts/{ana_id}"), None).await;
    assert_eq!(account["disabled"], true);
    assert_eq!(account["closures"][0]["state"], "done");
    assert_eq!(account["closures"][0]["billing"]["revoked_api_keys"], 2);
}

#[tokio::test]
async fn enabling_again_cancels_a_disable_billing_has_not_answered() {
    // Billing's own 401 (a wrong token): it did nothing, so the cancel can say so.
    let billing = start_billing(Mode::WrongToken).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let (_, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(done["billing"]["state"], "pending");

    let (status, enabled) = world.act(&ana.id, "enable", "Ana").await;
    assert_eq!(status, 200, "{enabled}");
    assert_eq!(enabled["billing"]["state"], "cancelled");
    assert_eq!(enabled["billing"]["maybe_reached_billing"], false);
    assert!(enabled["note"].as_str().unwrap().contains("billing closed nothing"), "{enabled}");
    assert_eq!(world.refresh(&ana.refresh).await, 401, "the old sign in does not come back");

    billing.set(Mode::Answer);
    let (_, sent) = world.admin("POST", "/v1/admin/closures/retry", Some(json!({}))).await;
    assert!(sent["sent"].as_array().unwrap().is_empty(), "nothing is sent after the cancel: {sent}");
    assert_eq!(billing.calls().len(), 1, "only the first, failed, attempt");

    // Disabled again and answered, then enabled: billing stays closed, and the answer says so.
    let (_, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(done["billing"]["state"], "done");
    let (_, enabled) = world.act(&ana.id, "enable", "Ana").await;
    let note = enabled["note"].as_str().unwrap();
    assert!(note.contains("does not reopen billing") && note.contains("/v1/service/closures/reopen"), "{note}");
}

#[tokio::test]
async fn a_refusal_of_billing_is_not_sent_again_and_is_shown() {
    let billing = start_billing(Mode::Invalid).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let (_, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(done["billing"]["state"], "failed");
    assert!(done["billing"]["last_error"].as_str().unwrap().contains("invalid_request"), "{done}");
    billing.set(Mode::Answer);
    let (_, sent) = world.admin("POST", "/v1/admin/closures/retry", Some(json!({}))).await;
    assert!(sent["sent"].as_array().unwrap().is_empty());
    let (_, failed) = world.admin("GET", "/v1/admin/closures?state=failed", None).await;
    assert_eq!(failed["items"].as_array().unwrap().len(), 1);
    assert_eq!(failed["counts"]["failed"], 1, "a count an alarm can read");
    let (_, stats) = world.admin("GET", "/v1/admin/stats", None).await;
    assert_eq!(stats["closures"]["failed"], 1);
    assert_eq!(billing.calls().len(), 1);
    // Named by its id, a failed closure is sent again.
    let id = failed["items"][0]["id"].as_str().unwrap().to_owned();
    let (status, sent) = world.admin("POST", "/v1/admin/closures/retry", Some(json!({ "id": id }))).await;
    assert_eq!(status, 200, "{sent}");
    assert_eq!(sent["sent"][0]["state"], "done");
    assert_eq!(billing.calls().len(), 2);
}

#[tokio::test]
async fn a_disable_of_an_owner_billing_deleted_ends_without_an_alarm_and_enable_says_so() {
    let billing = start_billing(Mode::Conflict).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let (_, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(done["billing"]["state"], "superseded", "{done}");
    assert_eq!(done["billing"]["billing_deleted"], true);
    let (_, list) = world.admin("GET", "/v1/admin/closures", None).await;
    assert_eq!(list["counts"]["failed"], 0, "no alarm: {list}");
    // A second disable sends nothing again: billing has the owner deleted.
    let (_, again) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(again["changed"], false);
    assert_eq!(billing.calls().len(), 1);
    let (status, enabled) = world.act(&ana.id, "enable", "Ana").await;
    assert_eq!(status, 409, "{enabled}");
    assert!(enabled["error"]["message"].as_str().unwrap().contains("deleted for good"), "{enabled}");
    // The audit entry says how it ended, not "pending".
    let audit = audit_text(&world.dir);
    let entry = audit.lines().find(|line| line.contains("billing.closure")).unwrap();
    assert!(entry.contains("superseded") && entry.contains("\"billing_deleted\":true"), "{entry}");
}

#[tokio::test]
async fn enable_names_the_reopen_when_an_earlier_disable_was_answered() {
    let billing = start_billing(Mode::Answer).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let (_, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(done["billing"]["state"], "done");
    world.act(&ana.id, "enable", "Ana").await;
    // Disabled again, and billing does nothing with it (its own 401).
    billing.set(Mode::WrongToken);
    let (_, again) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(again["billing"]["state"], "pending", "{again}");
    assert_eq!(again["billing"]["maybe_reached_billing"], false);
    let (_, enabled) = world.act(&ana.id, "enable", "Ana").await;
    let note = enabled["note"].as_str().unwrap();
    assert!(note.contains("/v1/service/closures/reopen") && !note.contains("closed nothing"), "{note}");
}

#[tokio::test]
async fn enable_says_not_known_for_a_disable_that_may_have_reached_billing_and_names_the_earlier_one() {
    let billing = start_billing(Mode::Answer).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let (_, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(done["billing"]["state"], "done");
    world.act(&ana.id, "enable", "Ana").await;
    // Disabled again, and this request reaches billing but its answer comes too late.
    billing.set(Mode::SlowCommit);
    let (_, again) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(again["billing"]["state"], "pending", "{again}");
    assert_eq!(again["billing"]["maybe_reached_billing"], true);
    let (_, enabled) = world.act(&ana.id, "enable", "Ana").await;
    let note = enabled["note"].as_str().unwrap();
    assert!(note.contains("not known"), "{note}");
    assert!(note.contains("An earlier disable") && note.contains("2026-12-24T10:00:00Z"), "{note}");
    assert!(!note.contains("closed nothing"), "{note}");
}

#[tokio::test]
async fn enable_ends_failed_closures_and_retry_refuses_an_open_account() {
    let billing = start_billing(Mode::Invalid).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let (_, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(done["billing"]["state"], "failed");
    let id = done["billing"]["id"].as_str().unwrap().to_owned();
    let (_, enabled) = world.act(&ana.id, "enable", "Ana").await;
    assert_eq!(enabled["cancelled_failed"][0]["id"], id, "{enabled}");
    assert_eq!(enabled["note"], "billing refused the disable of this account, so it closed nothing", "{enabled}");
    let (_, list) = world.admin("GET", "/v1/admin/closures", None).await;
    assert_eq!(list["counts"]["failed"], 0, "no hourly alarm any more");
    billing.set(Mode::Answer);
    let (status, refused) = world.admin("POST", "/v1/admin/closures/retry", Some(json!({ "id": id }))).await;
    assert_eq!(status, 409, "{refused}");
    assert_eq!(billing.calls().len(), 1, "an open account is not closed by a retry");
}

#[tokio::test]
async fn a_429_ends_the_pass_and_does_not_count_as_an_attempt() {
    let billing = start_billing(Mode::WrongToken).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let bob = world.join("Beta", "Bob", Role::Owner).await;
    world.act(&ana.id, "disable", "Ana").await;
    world.act(&bob.id, "disable", "Bob").await;
    assert_eq!(billing.calls().len(), 2);
    billing.set(Mode::TooMany);
    let (status, sent) = world.admin("POST", "/v1/admin/closures/retry", Some(json!({}))).await;
    assert_eq!(status, 200, "{sent}");
    assert_eq!(billing.calls().len(), 3, "the pass stopped at the first 429: {sent}");
    assert_eq!(sent["sent"].as_array().unwrap().len(), 1);
    assert_eq!(sent["sent"][0]["attempts"], 1, "a 429 is not an attempt");
    assert_eq!(sent["sent"][0]["maybe_reached_billing"], false);
    // The one that met the limit is sent again in about the second billing asked for. The
    // other was not sent in this pass and waits at least as long.
    let next = sent["sent"][0]["next_attempt_ms"].as_u64().unwrap();
    assert!(next <= now() * 1000 + 5_000 && next + 2_000 > now() * 1000, "{sent}");
    let (_, waiting) = world.admin("GET", "/v1/admin/closures?state=pending", None).await;
    assert_eq!(waiting["items"].as_array().unwrap().len(), 2);
    for item in waiting["items"].as_array().unwrap() {
        assert!(item["next_attempt_ms"].as_u64().unwrap() >= next.saturating_sub(10), "{item}");
    }
}

#[tokio::test]
async fn a_repeated_disable_does_not_trust_the_answer_to_an_earlier_disable() {
    let billing = start_billing(Mode::Answer).await;
    let dir = temp_dir("earlier-disable");
    let ana_id = {
        let world = start(Setup { billing: Some(&billing), idp: None, dir: Some(&dir) }).await;
        let ana = world.join("Acme", "Ana", Role::Owner).await;
        let (_, done) = world.act(&ana.id, "disable", "Ana").await;
        assert_eq!(done["billing"]["state"], "done");
        world.act(&ana.id, "enable", "Ana").await;
        world.server.shutdown();
        ana.id
    };
    // That closure is an hour old, from the disable before the enable.
    for entry in std::fs::read_dir(dir.join("closures")).unwrap().flatten() {
        let mut closure: Value = serde_json::from_slice(&std::fs::read(entry.path()).unwrap()).unwrap();
        closure["created_ms"] = json!(now() * 1000 - 3_600_000);
        std::fs::write(entry.path(), closure.to_string()).unwrap();
    }
    {
        // Disabled again while billing is not configured: no closure is written.
        let world = start(Setup { billing: None, idp: None, dir: Some(&dir) }).await;
        world.act(&ana_id, "disable", "Ana").await;
        world.server.shutdown();
    }
    let world = start(Setup { billing: Some(&billing), idp: None, dir: Some(&dir) }).await;
    let (_, again) = world.act(&ana_id, "disable", "Ana").await;
    assert_eq!(again["changed"], false);
    assert_eq!(again["billing"]["state"], "done", "{again}");
    assert_eq!(billing.calls().len(), 2, "billing was told of this disable too");
}

#[tokio::test]
async fn closing_a_team_says_when_billing_has_not_closed_it_yet() {
    let billing = start_billing(Mode::WrongToken).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let body = json!({ "owner_kind": "team", "owner_id": ana.workspace, "action": "disable", "confirm": "Acme" });
    let (status, closed) = world.admin("POST", "/v1/admin/closures", Some(body)).await;
    assert_eq!(status, 200, "{closed}");
    assert_eq!(closed["billing"]["state"], "pending");
    let note = closed["note"].as_str().unwrap();
    assert!(note.contains("has not closed the team yet"), "{note}");
}

#[tokio::test]
async fn closing_an_account_that_exists_here_with_delete_is_refused() {
    let billing = start_billing(Mode::Answer).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    world.act(&ana.id, "disable", "Ana").await;
    let body = json!({ "owner_kind": "account", "owner_id": ana.id, "action": "delete", "confirm": "Ana" });
    let (status, refused) = world.admin("POST", "/v1/admin/closures", Some(body)).await;
    assert_eq!(status, 409, "{refused}");
    assert!(refused["error"]["message"].as_str().unwrap().contains("/delete"), "{refused}");
}

#[tokio::test]
async fn a_400_that_is_not_billing_s_answer_is_sent_again() {
    let billing = start_billing(Mode::ProxyBadRequest).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let (_, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(done["billing"]["state"], "pending", "{done}");
    assert!(done["billing"]["last_error"].as_str().unwrap().contains("without its error body"), "{done}");
    billing.set(Mode::Answer);
    let (_, sent) = world.admin("POST", "/v1/admin/closures/retry", Some(json!({}))).await;
    assert_eq!(sent["sent"][0]["state"], "done", "{sent}");
}

#[tokio::test]
async fn an_enable_after_an_unanswered_request_does_not_promise_that_billing_closed_nothing() {
    let billing = start_billing(Mode::SlowCommit).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    // The request reached billing and its answer comes too late (the timeout is 2 seconds).
    let (_, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(done["billing"]["state"], "pending", "{done}");
    assert_eq!(done["billing"]["maybe_reached_billing"], true);
    let (status, enabled) = world.act(&ana.id, "enable", "Ana").await;
    assert_eq!(status, 200, "{enabled}");
    let note = enabled["note"].as_str().unwrap();
    assert!(note.contains("not known") && note.contains("/v1/service/closures/reopen"), "{note}");
    assert!(!note.contains("closed nothing"), "{note}");
}

#[tokio::test]
async fn a_disable_cancelled_during_a_send_pass_is_not_sent_after_it() {
    let billing = start_billing(Mode::WrongToken).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let bob = world.join("Beta", "Bob", Role::Owner).await;
    world.act(&ana.id, "disable", "Ana").await;
    world.act(&bob.id, "disable", "Bob").await;
    assert_eq!(billing.calls().len(), 2);
    // A pass over both, slow at billing, and an enable of one of them while it runs.
    billing.set(Mode::SlowCommit);
    let retry = world.admin("POST", "/v1/admin/closures/retry", Some(json!({})));
    let enable = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        world.act(&bob.id, "enable", "Bob").await
    };
    let ((_, _sent), (status, enabled)) = tokio::join!(retry, enable);
    assert_eq!(status, 200, "{enabled}");
    let note = enabled["note"].as_str().unwrap();
    let bob_sent_after =
        billing.calls().iter().skip(2).filter(|(_, _, body)| body["owner_id"] == bob.id.as_str()).count();
    if note.contains("closed nothing") {
        assert_eq!(bob_sent_after, 0, "the enable said nothing was closed, and the disable was sent anyway: {note}");
    } else {
        assert!(note.contains("not known"), "{note}");
    }
}

#[tokio::test]
async fn a_disabled_person_cannot_come_back_with_an_invite_they_made() {
    let world = start(Setup { billing: None, idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let api = world.api();
    let invites = format!("/v1/workspaces/{}/invites", ana.workspace);
    let made = api.post(&ana.access, &invites, &json!({ "role": "operator", "max_uses": 10 })).await.unwrap();
    let code = made["code"].as_str().unwrap().to_owned();
    assert!(api.preview_invite(&code).await.is_ok());
    let (_, plan) =
        world.admin("POST", &format!("/v1/admin/accounts/{}/disable", ana.id), Some(json!({ "dry_run": true }))).await;
    assert_eq!(plan["would"]["refuse_its_open_invites"], 1, "{plan}");
    world.act(&ana.id, "disable", "Ana").await;
    assert!(api.preview_invite(&code).await.is_err());
    assert!(api.redeem_invite(&code, None, Some("Ana again"), "laptop").await.is_err());
    // Enabled again: the invite works again.
    world.act(&ana.id, "enable", "Ana").await;
    assert!(api.preview_invite(&code).await.is_ok());
}

#[tokio::test]
async fn an_invite_account_is_disabled_only_when_the_operator_says_it_is_final() {
    let world = start(Setup { billing: None, idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let path = format!("/v1/admin/accounts/{}/disable", ana.id);
    let (_, plan) = world.admin("POST", &path, Some(json!({ "dry_run": true }))).await;
    assert_eq!(plan["would"]["cannot_sign_in_again_after_enable"], true, "{plan}");
    assert!(plan["would"]["warning"].as_str().unwrap().contains("invite"));
    let (status, refused) = world.admin("POST", &path, Some(json!({ "confirm": "Ana" }))).await;
    assert_eq!(status, 400, "{refused}");
    assert!(refused["error"]["message"].as_str().unwrap().contains("final_for_invite_account"));
    assert_eq!(world.me(&ana.access).await.0, 200, "nothing changed");
    let (status, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(status, 200, "{done}");
    assert_eq!(done["cannot_sign_in_again_after_enable"], true);
}

#[tokio::test]
async fn teams_the_person_alone_owns_are_named_and_can_be_closed_at_billing() {
    let billing = start_billing(Mode::Answer).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let (_, plan) =
        world.admin("POST", &format!("/v1/admin/accounts/{}/disable", ana.id), Some(json!({ "dry_run": true }))).await;
    assert_eq!(plan["would"]["only_owner_of"][0]["id"], ana.workspace, "{plan}");
    let (_, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(done["only_owner_of"][0]["name"], "Acme", "{done}");
    assert!(done["teams_left_open"].as_str().unwrap().contains("/v1/admin/closures"));

    // The team is closed at billing, the workspace stays here.
    let close = |confirm: &str, dry_run: bool| json!({ "owner_kind": "team", "owner_id": ana.workspace, "action": "disable", "confirm": confirm, "dry_run": dry_run });
    let (status, plan) = world.admin("POST", "/v1/admin/closures", Some(close("Acme", true))).await;
    assert_eq!(status, 200, "{plan}");
    assert_eq!((plan["exists_here"].clone(), plan["confirm_matches"].clone()), (json!(true), json!(true)));
    assert_eq!(world.admin("POST", "/v1/admin/closures", Some(close("Wrong", false))).await.0, 400);
    let (status, closed) = world.admin("POST", "/v1/admin/closures", Some(close("Acme", false))).await;
    assert_eq!(status, 200, "{closed}");
    assert_eq!(closed["billing"]["state"], "done");
    assert!(closed["note"].as_str().unwrap().contains("only billing closed the team"), "{closed}");
    let team_calls: Vec<Value> =
        billing.calls().into_iter().map(|(_, _, body)| body).filter(|b| b["owner_kind"] == "team").collect();
    assert_eq!(team_calls[0]["owner_id"], ana.workspace);
    assert_eq!(team_calls[0]["action"], "disable");
    let (_, workspace) = world.admin("GET", &format!("/v1/admin/workspaces/{}", ana.workspace), None).await;
    assert_eq!(workspace["id"], ana.workspace, "the workspace stays");

    // An owner removed before billing was configured: confirm is the id again, the action delete.
    let gone = "ws_0123456789abcdef01234567";
    let body = json!({ "owner_kind": "team", "owner_id": gone, "action": "delete", "confirm": gone });
    let (status, closed) = world.admin("POST", "/v1/admin/closures", Some(body)).await;
    assert_eq!(status, 200, "{closed}");
    assert_eq!(closed["exists_here"], false);
    let account_gone = "acct_0123456789abcdef01234567";
    let body =
        json!({ "owner_kind": "account", "owner_id": account_gone, "action": "delete", "confirm": account_gone });
    assert_eq!(world.admin("POST", "/v1/admin/closures", Some(body)).await.0, 200);
    // An open account is closed with its own disable, never here.
    let bob = world.join("Beta", "Bob", Role::Owner).await;
    let body = json!({ "owner_kind": "account", "owner_id": bob.id, "action": "disable", "confirm": "Bob" });
    assert_eq!(world.admin("POST", "/v1/admin/closures", Some(body)).await.0, 409);
    // A read only client may not.
    let body = json!({ "owner_kind": "team", "owner_id": gone, "action": "delete", "confirm": gone });
    assert_eq!(world.admin_as("hq", HQ_KEY, "POST", "/v1/admin/closures", Some(body), "x").await.0, 403);
}

#[tokio::test]
async fn an_account_disabled_before_billing_is_closed_by_a_second_disable() {
    let billing = start_billing(Mode::Answer).await;
    let dir = temp_dir("before-billing");
    let ana_id = {
        let world = start(Setup { billing: None, idp: None, dir: Some(&dir) }).await;
        let ana = world.join("Acme", "Ana", Role::Owner).await;
        world.act(&ana.id, "disable", "Ana").await;
        world.server.shutdown();
        ana.id
    };
    let world = start(Setup { billing: Some(&billing), idp: None, dir: Some(&dir) }).await;
    let (_, plan) =
        world.admin("POST", &format!("/v1/admin/accounts/{ana_id}/disable"), Some(json!({ "dry_run": true }))).await;
    assert_eq!(plan["would"]["tell_billing"], true, "{plan}");
    let (_, again) = world.act(&ana_id, "disable", "Ana").await;
    assert_eq!(again["changed"], false);
    assert_eq!(again["billing"]["state"], "done", "{again}");
    let (_, again) = world.act(&ana_id, "disable", "Ana").await;
    assert_eq!(again["billing"]["state"], "done");
    assert_eq!(billing.calls().len(), 1, "once answered, not again");
}

#[tokio::test]
async fn workspace_deletes_are_bounded_per_account_while_billing_is_on() {
    let billing = start_billing(Mode::Answer).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let api = world.api();
    let mut refused = None;
    for round in 0..25 {
        let made = api.post(&ana.access, "/v1/workspaces", &json!({ "name": format!("T{round}") })).await.unwrap();
        let ws = made["id"].as_str().unwrap().to_owned();
        if let Err(error) = api.delete(&ana.access, &format!("/v1/workspaces/{ws}")).await {
            refused = Some((round, error.to_string()));
            break;
        }
    }
    let (round, why) = refused.expect("a limit");
    assert_eq!(round, 20, "{why}");
    assert!(why.contains("a day"), "{why}");
}

#[tokio::test]
async fn without_billing_nothing_is_sent_or_kept() {
    let world = start(Setup { billing: None, idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let (status, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(status, 200, "{done}");
    assert_eq!(done["billing"]["state"], "not_configured");
    let (_, list) = world.admin("GET", "/v1/admin/closures", None).await;
    assert_eq!(list["billing_configured"], false);
    assert!(!world.dir.join("closures").exists());
    // Deleting a workspace on a self hosted server is as before.
    let bob = world.join("Beta", "Bob", Role::Owner).await;
    world.api().delete(&bob.access, &format!("/v1/workspaces/{}", bob.workspace)).await.unwrap();
    assert!(!world.dir.join("closures").exists());
}

// ---------------------------------------------------------------- teams

#[tokio::test]
async fn removing_a_team_tells_billing_with_the_workspace_id() {
    let billing = start_billing(Mode::Answer).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let (_, me) = world.me(&ana.access).await;
    assert_eq!(me["workspaces"][0]["id"], ana.workspace);

    world.api().delete(&ana.access, &format!("/v1/workspaces/{}", ana.workspace)).await.unwrap();
    wait_until("billing to hear of the team", || !billing.calls().is_empty()).await;
    let calls = billing.calls();
    assert_eq!(calls[0].2["owner_kind"], "team");
    assert_eq!(calls[0].2["owner_id"], ana.workspace);
    assert_eq!(calls[0].2["action"], "delete");
    assert_eq!(calls[0].2["requested_by"], format!("collab:{}", ana.id));
    // Where billing checks a token, the team is gone (no role in it).
    let (status, me) = world.me(&ana.access).await;
    assert_eq!(status, 200);
    assert!(me["workspaces"].as_array().unwrap().is_empty(), "{me}");
}

// ---------------------------------------------------------------- the operator's credentials

#[tokio::test]
async fn closing_needs_a_signed_request_of_a_client_with_close_access() {
    let billing = start_billing(Mode::Answer).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let path = format!("/v1/admin/accounts/{}/disable", ana.id);
    let body = json!({ "confirm": "Ana" });

    // No signature at all.
    let unsigned = http().post(format!("{}{path}", world.url)).json(&body).send().await.unwrap();
    assert_eq!(unsigned.status().as_u16(), 400);
    // A wrong key.
    let (status, _) =
        world.admin_as("ops", "a-wrong-key-a-wrong-key-a-wrong-key-0", "POST", &path, Some(body.clone()), "x").await;
    assert_eq!(status, 401);
    // A signature over another body.
    let mut signed = Signed {
        client: "ops".into(),
        timestamp: now().to_string(),
        actor: ACTOR.into(),
        request_id: "req-x".into(),
        reason: "x".into(),
        signature: String::new(),
    };
    signed.signature = sign(OPS_KEY, &signed, "POST", &path, br#"{"confirm":"Ana","dry_run":true}"#);
    let swapped = http()
        .post(format!("{}{path}", world.url))
        .header("x-admin-client", "ops")
        .header("x-admin-timestamp", &signed.timestamp)
        .header("x-admin-actor", ACTOR)
        .header("x-admin-request-id", "req-x")
        .header("x-admin-reason", "x")
        .header("x-admin-signature", &signed.signature)
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(swapped.status().as_u16(), 401);
    // A read only client may look (dry run), not close.
    let (status, _) = world.admin_as("hq", HQ_KEY, "POST", &path, Some(json!({ "dry_run": true })), "").await;
    assert_eq!(status, 200);
    let (status, refused) = world.admin_as("hq", HQ_KEY, "POST", &path, Some(body.clone()), "x").await;
    assert_eq!(status, 403, "{refused}");
    // No reason.
    let (status, refused) = world.admin_as("ops", OPS_KEY, "POST", &path, Some(body.clone()), "").await;
    assert_eq!(status, 400, "{refused}");
    assert_eq!(world.me(&ana.access).await.0, 200, "still signed in after every refusal");
    assert!(billing.calls().is_empty());
    let audit = audit_text(&world.dir);
    assert!(audit.contains("admin.auth"), "refusals are audited");
}

#[tokio::test]
async fn billing_configured_without_its_token_does_not_start() {
    let dir = temp_dir("no-token");
    let yaml = format!(
        "public_url: http://127.0.0.1:8790\ndata_dir: {}\nbilling: {{ url: 'http://127.0.0.1:9', token_env: BILL }}\n",
        dir.display()
    );
    let config: CollabConfig = graphrt_core::yaml::from_str(&yaml, true).unwrap();
    let options = Options {
        config,
        signing_key: None,
        secrets_key: None,
        client_ids: Default::default(),
        client_secrets: Default::default(),
        verifiers: None,
    };
    let error = Server::open_with_keys(options, &ServiceKeys::default()).unwrap_err();
    assert!(error.to_string().contains("$BILL"), "{error}");
}

fn audit_text(dir: &Path) -> String {
    fn read(dir: &Path, out: &mut String) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                read(&path, out);
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                out.push_str(&text);
            }
        }
    }
    let mut out = String::new();
    read(&dir.join("audit"), &mut out);
    out
}

// ---------------------------------------------------------------- rollback

/// The account as graphrt 2.1.0 reads it (crates/graphrt-collab/src/server/accounts.rs at
/// v2.1.0, copied as it was). A rollback to that version must still open what this one writes.
mod v2_1_0 {
    use serde::Deserialize;

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum AccountKind {
        Oidc,
        Invite,
    }

    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    pub struct RefreshRecord {
        family: String,
        hash: String,
        created_ms: u64,
        expires_ms: u64,
        #[serde(default)]
        retired: bool,
        #[serde(default)]
        device: String,
    }

    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    pub struct Account {
        pub id: String,
        pub kind: AccountKind,
        #[serde(default)]
        pub subject: String,
        #[serde(default)]
        pub email: Option<String>,
        pub name: String,
        #[serde(default)]
        pub groups: Vec<String>,
        pub created_ms: u64,
        #[serde(default)]
        pub last_seen_ms: u64,
        #[serde(default)]
        pub disabled: bool,
        #[serde(default)]
        refresh: Vec<RefreshRecord>,
    }
}

#[tokio::test]
async fn what_this_version_writes_opens_in_the_version_before() {
    let billing = start_billing(Mode::Down).await;
    let world = start(Setup { billing: Some(&billing), idp: None, dir: None }).await;
    let ana = world.join("Acme", "Ana", Role::Owner).await;
    let (status, done) = world.act(&ana.id, "disable", "Ana").await;
    assert_eq!(status, 200, "{done}");
    let text = std::fs::read_to_string(world.dir.join("accounts").join(format!("{}.json", ana.id))).unwrap();
    let old: v2_1_0::Account = serde_json::from_str(&text).unwrap();
    assert_eq!(old.id, ana.id);
    assert!(old.disabled, "2.1.0 sees the account as disabled too");
    // The layout keeps its format number, and the closures sit in a folder 2.1.0 never reads.
    assert_eq!(std::fs::read_to_string(world.dir.join("format")).unwrap().trim(), "1");
    assert_eq!(graphrt_collab::server::DATA_FORMAT, 1);
    assert!(world.dir.join("closures").is_dir());
}
