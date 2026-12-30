//! The HTTP API and the sync endpoint.
//!
//! Every route but the public ones (`/healthz`, `/readyz`, `/v1/info`,
//! `/join`, the sign in routes) needs `Authorization: Bearer <access token>`.
//! Workspace routes look up the caller's current role on every request: a
//! non member gets 404 (outsiders learn nothing), a member without the role
//! 403 (written to the audit log as `denied`).

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post, put};
use graphrt_console::Role;
use graphrt_console::audit::{Actor, Event};
use serde::Deserialize;
use serde_json::{Value, json};

use super::accounts::{Account, AccountKind, NewIdentity};
use super::error::{ServerError, ServerResult};
use super::room;
use super::sync;
use super::tls::{PeerAddr, TlsListener, server_config};
use super::token::AccessClaims;
use super::util::{is_id, now_ms, random_token, sha256_hex};
use super::workspaces::{DEFAULT_INVITE_HOURS, Workspace, WorkspaceFiles};
use super::{AuthCode, Mode, PendingLogin, Server};
use crate::protocol::{BEARER_SUBPROTOCOL_PREFIX, Control, Frame, SUBPROTOCOL};

/// The largest request body.
const MAX_BODY_BYTES: usize = 256 * 1024;

/// A failed request: JSON `{"error": {"code", "message"}}`.
#[derive(Debug)]
pub struct ApiError(pub ServerError);

impl From<ServerError> for ApiError {
    fn from(error: ServerError) -> Self {
        Self(error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let message = match &self.0 {
            // Internal details go to the log, not to the caller.
            ServerError::Io(why) | ServerError::Internal(why) | ServerError::Config(why) => {
                eprintln!("warning: collab: {why}");
                "something went wrong on the server".to_owned()
            }
            other => other.to_string(),
        };
        let body = json!({ "error": { "code": self.0.code(), "message": message } });
        let mut response = (status, Json(body)).into_response();
        if status == StatusCode::UNAUTHORIZED {
            response.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response
    }
}

type ApiResult = Result<Response, ApiError>;

/// A JSON request body. A body that is too large or not valid for the route is `400` with the
/// usual JSON error, not the plain text answer of the framework.
struct ApiJson<T>(T);

impl<S: Send + Sync, T: serde::de::DeserializeOwned> axum::extract::FromRequest<S> for ApiJson<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, _state: &S) -> Result<Self, ApiError> {
        Json::<T>::from_request_body(request).await.map(|Json(value)| Self(value))
    }
}

/// A query string that is checked like the rest: a missing or malformed parameter is `400` JSON.
struct ApiQuery<T>(T);

impl<S: Send + Sync, T: serde::de::DeserializeOwned> axum::extract::FromRequestParts<S> for ApiQuery<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut axum::http::request::Parts, _state: &S) -> Result<Self, ApiError> {
        Query::<T>::try_from_uri(&parts.uri)
            .map(|Query(value)| Self(value))
            .map_err(|error| ServerError::BadRequest(format!("the query is not valid: {error}")).into())
    }
}

/// An address that matches no route.
async fn no_such_route() -> ApiError {
    ServerError::NotFound("no such route".into()).into()
}

/// A route that exists, with a method it does not serve.
async fn wrong_method() -> Response {
    let mut response = ApiError(ServerError::BadRequest("this route does not take this method".into())).into_response();
    *response.status_mut() = StatusCode::METHOD_NOT_ALLOWED;
    response
}

/// Set `key` of a JSON object (a no op on other values).
fn set(value: &mut Value, key: &str, new: Value) {
    if let Some(object) = value.as_object_mut() {
        object.insert(key.to_owned(), new);
    }
}

fn ok(value: Value) -> ApiResult {
    Ok(Json(value).into_response())
}

/// The caller of a request, from its access token.
#[derive(Debug)]
struct Caller {
    account: Account,
    claims: AccessClaims,
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim)
}

impl Server {
    fn caller(&self, headers: &HeaderMap) -> ServerResult<Caller> {
        let token = bearer(headers).ok_or_else(|| ServerError::Unauthorized("sign in first".into()))?;
        self.caller_of(token)
    }

    fn caller_of(&self, token: &str) -> ServerResult<Caller> {
        let claims = self.signing.verify(token, now_ms() / 1000)?;
        let account = self
            .accounts
            .get(&claims.sub)
            .filter(|a| !a.disabled)
            .ok_or_else(|| ServerError::Unauthorized("this account cannot sign in".into()))?;
        Ok(Caller { account, claims })
    }

    /// The workspace `ws` when the caller is a member with at least `min`.
    fn member(&self, caller: &Caller, ws: &str, min: Role, action: &str) -> ServerResult<Member> {
        if caller.claims.ws.as_deref().is_some_and(|scoped| scoped != ws) {
            return Err(ServerError::Forbidden("this access token is for another workspace".into()));
        }
        let (workspace, role) = self.workspaces.membership(ws, &caller.account.id)?;
        let files = self.workspaces.files(ws)?;
        if role < min {
            files.record(Event::ok(actor(&caller.account, Some(role)), action).outcome("denied").status(403));
            return Err(ServerError::Forbidden(format!("this needs the {} role in the workspace", min.name())));
        }
        Ok(Member { workspace, role, files })
    }
}

struct Member {
    workspace: Workspace,
    role: Role,
    files: Arc<WorkspaceFiles>,
}

fn actor(account: &Account, role: Option<Role>) -> Actor {
    Actor {
        kind: "user".into(),
        id: account.id.clone(),
        email: account.email.clone(),
        role: role.map(|r| r.name().into()),
    }
}

/// The router of the server. Mount it at the root (`Router::merge` in an app
/// that serves it next to its own routes): a path prefix of the public URL,
/// e.g. `/collab`, is handled here. Such an app also calls
/// [`start_housekeeping`] once, and [`Server::shutdown`] when it stops.
pub fn router(server: &Arc<Server>) -> Router {
    let api = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(|| async { "ready" }))
        .route("/v1/info", get(info))
        .route("/join", get(join_page))
        .route("/join.js", get(join_script))
        .route("/v1/auth/login", get(login))
        .route("/v1/auth/callback", get(callback))
        .route("/v1/auth/token", post(token))
        .route("/v1/auth/scoped", post(scoped))
        .route("/v1/auth/logout", post(logout))
        .route("/v1/invites/preview", post(preview_invite))
        .route("/v1/invites/redeem", post(redeem_invite))
        .route("/v1/me", get(me))
        .route("/v1/workspaces", get(list_workspaces).post(create_workspace))
        .route("/v1/workspaces/{ws}", get(get_workspace).patch(rename_workspace).delete(delete_workspace))
        .route("/v1/workspaces/{ws}/manager", put(set_manager).delete(clear_manager))
        .route("/v1/managed/workspaces/{ws}", axum::routing::delete(delete_managed_workspace))
        .route("/v1/workspaces/{ws}/members", get(list_members))
        .route("/v1/workspaces/{ws}/members/{account}", put(set_member).delete(remove_member))
        .route("/v1/workspaces/{ws}/invites", get(list_invites).post(create_invite))
        .route("/v1/workspaces/{ws}/invites/{invite}", axum::routing::delete(revoke_invite))
        .route("/v1/workspaces/{ws}/projects", get(list_projects).post(create_project))
        .route("/v1/workspaces/{ws}/projects/{project}", get(get_project).patch(rename_project).delete(delete_project))
        .route("/v1/workspaces/{ws}/projects/{project}/sync", get(sync_session))
        .route("/v1/workspaces/{ws}/projects/{project}/versions", get(list_versions).post(save_version))
        .route("/v1/workspaces/{ws}/projects/{project}/versions/{version}", get(get_version))
        .route("/v1/workspaces/{ws}/projects/{project}/versions/{version}/restore", post(restore_version))
        // The operator's admin API (preview): 404 unless `admin.clients` names a client.
        .route("/v1/admin/stats", get(admin_stats))
        .route("/v1/admin/accounts", get(admin_accounts))
        .route("/v1/admin/accounts/{account}", get(admin_account))
        .route("/v1/admin/accounts/{account}/{action}", post(admin_account_action))
        .route("/v1/admin/closures", get(admin_closures).post(admin_close_owner))
        .route("/v1/admin/closures/retry", post(admin_retry_closures))
        .route("/v1/admin/workspaces", get(admin_workspaces))
        .route("/v1/admin/workspaces/{ws}", get(admin_workspace))
        .route("/v1/workspaces/{ws}/audit", get(audit))
        .route("/v1/workspaces/{ws}/secrets", get(list_secrets))
        .route("/v1/workspaces/{ws}/secrets/{name}", put(set_secret).delete(remove_secret))
        .route("/v1/workspaces/{ws}/services", get(list_services))
        .route("/v1/workspaces/{ws}/services/{plugin}/{service}", put(grant_service))
        .route("/v1/workspaces/{ws}/services/{plugin}/{service}/call", post(call_service))
        .fallback(no_such_route)
        .method_not_allowed_fallback(wrong_method)
        .layer(middleware::from_fn_with_state(Arc::clone(server), limit))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(Arc::clone(server));
    let prefix = server.public.prefix.clone();
    if prefix.is_empty() { api } else { Router::new().nest(&prefix, api) }
}

/// Serve on the configured address (HTTPS with `tls`) until `shutdown` resolves.
///
/// @throws ServerError - When the address cannot be bound or the TLS files are unusable.
pub async fn serve(
    server: Arc<Server>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> ServerResult<()> {
    let listen = server.config.listen;
    let tcp = tokio::net::TcpListener::bind(listen)
        .await
        .map_err(|error| ServerError::Io(format!("cannot listen on {listen}: {error}")))?;
    serve_on(server, tcp, shutdown).await
}

/// Serve on `tcp` (tests bind a port first).
///
/// @throws ServerError - When the TLS files are unusable or the server fails.
pub async fn serve_on(
    server: Arc<Server>,
    tcp: tokio::net::TcpListener,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> ServerResult<()> {
    spawn_housekeeping(&server);
    let app = router(&server).into_make_service_with_connect_info::<PeerAddr>();
    let closing = Arc::clone(&server);
    // Open sync sessions are told to leave first, else the graceful shutdown waits for them.
    let shutdown = async move {
        shutdown.await;
        closing.rooms.checkpoint_all();
    };
    let result = match &server.config.tls {
        Some(tls) => {
            let listener = TlsListener::new(tcp, server_config(&tls.cert, &tls.key)?)?;
            axum::serve(listener, app).with_graceful_shutdown(shutdown).await
        }
        None => axum::serve(tcp, app).with_graceful_shutdown(shutdown).await,
    };
    server.shutdown();
    result.map_err(|error| ServerError::Io(error.to_string()))
}

/// Start the background work [`serve_on`] runs (expired sign ins, audit
/// retention), for an app that mounts [`router`] in its own server. It stops
/// when the last handle on `server` is dropped.
pub fn start_housekeeping(server: &Arc<Server>) {
    spawn_housekeeping(server);
}

fn spawn_housekeeping(server: &Arc<Server>) {
    spawn_closure_worker(server);
    let weak = Arc::downgrade(server);
    tokio::spawn(async move {
        let mut minute = tokio::time::interval(std::time::Duration::from_secs(60));
        let mut ticks: u64 = 0;
        loop {
            minute.tick().await;
            let Some(server) = weak.upgrade() else { return };
            server.prune_logins();
            if ticks.is_multiple_of(24 * 60) {
                if let Err(error) = server.audit.prune() {
                    eprintln!("warning: collab: audit retention: {error}");
                }
                for (workspace, _) in server.workspaces.all() {
                    if let Ok(files) = server.workspaces.files(&workspace)
                        && let Err(error) = files.audit.prune()
                    {
                        eprintln!("warning: collab: audit retention of {workspace}: {error}");
                    }
                }
            }
            ticks += 1;
        }
    });
}

/// Workspaces one account may delete in a day while billing is configured.
pub(crate) const WORKSPACE_DELETES_PER_DAY: u32 = 20;

/// How often waiting closures are looked at (each has its own pause, see `closures.rs`).
const CLOSURE_TICK: std::time::Duration = std::time::Duration::from_secs(15);

/// Send closures waiting for billing: every one at start (also those left by a run that
/// stopped), then each when its pause is over. Nothing runs without billing.
fn spawn_closure_worker(server: &Arc<Server>) {
    if !server.closures.enabled() {
        return;
    }
    let weak = Arc::downgrade(server);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(CLOSURE_TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut first = true;
        let mut ticks: u64 = 0;
        loop {
            tick.tick().await;
            let Some(server) = weak.upgrade() else { return };
            server.closures.send(None, first, |closure| server.record_closure(closure)).await;
            // Failed closures and those waiting too long, by age (also one whose send was cut
            // off), at most once an hour each: a fixed word log shipping can alarm on.
            for closure in server.closures.due_for_log() {
                eprintln!("{}", super::admin::closure_stuck_line(&closure));
            }
            if ticks.is_multiple_of(4 * 60 * 24) {
                server.prune_closures();
            }
            first = false;
            ticks += 1;
        }
    });
}

/// Rate limits: per account for signed in requests, per address otherwise.
async fn limit(State(server): State<Arc<Server>>, request: Request, next: Next) -> Response {
    let key = match bearer(request.headers()).and_then(|t| server.signing.verify(t, now_ms() / 1000).ok()) {
        Some(claims) => format!("acct:{}", claims.sub),
        None => format!("ip:{}", client_ip(&server, &request)),
    };
    if !server.requests.allow(&key) {
        return ApiError(ServerError::TooMany("too many requests, slow down".into())).into_response();
    }
    next.run(request).await
}

fn client_ip(server: &Server, request: &Request) -> String {
    if server.config.behind_proxy
        && let Some(forwarded) = request.headers().get("x-forwarded-for").and_then(|v| v.to_str().ok())
        && let Some(last) = forwarded.rsplit(',').next()
    {
        return last.trim().to_owned();
    }
    // `PeerAddr` when served here, a plain `SocketAddr` when an app mounts the router.
    let extensions = request.extensions();
    extensions
        .get::<ConnectInfo<PeerAddr>>()
        .map(|ConnectInfo(PeerAddr(addr))| addr.ip().to_string())
        .or_else(|| {
            extensions.get::<ConnectInfo<std::net::SocketAddr>>().map(|ConnectInfo(addr)| addr.ip().to_string())
        })
        .unwrap_or_default()
}

async fn info(State(server): State<Arc<Server>>) -> ApiResult {
    let mode = match server.config.mode {
        Mode::Hosted => "hosted",
        Mode::SelfHosted => "self_hosted",
    };
    ok(json!({
        "server": "graphrt-collab",
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": SUBPROTOCOL,
        "mode": mode,
        "public_url": server.public.join(""),
        "sign_in": {
            "oidc": !server.providers.is_empty(),
            "provider": server.providers.first().map(|p| p.issuer.clone()),
            "providers": server.providers.iter().map(|p| json!({ "id": p.id, "name": p.name })).collect::<Vec<_>>(),
            "invite_codes": server.config.auth.invite_accounts(),
        },
        "limits": {
            "max_message_bytes": server.config.limits.max_message_bytes,
            "max_doc_bytes": server.config.limits.max_doc_bytes,
        },
    }))
}

/// The page an invite link opens (`<public_url>/join#<code>`): it previews
/// the invite, signs in with an identity provider and redeems the invite in
/// the browser (`join/join.js`), or tells how to join with Desktop. The code
/// stays in the URL fragment, which the browser never sends to a server.
/// `?return_to=` must be one of the `return_urls` of a web client exactly:
/// the page offers it as the way back to the app once joined.
async fn join_page(State(server): State<Arc<Server>>, ApiQuery(query): ApiQuery<JoinQuery>) -> Response {
    let return_to = query.return_to.unwrap_or_default();
    if !return_to.is_empty() && !server.is_return_url(&return_to) {
        let body = JOIN_NOTICE.replace("{style}", JOIN_STYLE).replace("{logo}", JOIN_LOGO).replace(
            "{message}",
            "This invite link names an app this server does not know (<code>return_to</code>). \
Open the link you received without changes.",
        );
        return html_page(StatusCode::BAD_REQUEST, body);
    }
    let body = join_page_html(
        server.config.mode,
        &JoinPageValues {
            api: &server.public.join(""),
            page: &server.join_page_url(),
            return_to: &return_to,
            script: &server.public.join("/join.js"),
            server_url: &server.public.join(""),
        },
    );
    html_page(StatusCode::OK, body)
}

/// What [`join_page_html`] puts in the page, as text (it escapes them).
struct JoinPageValues<'a> {
    api: &'a str,
    page: &'a str,
    return_to: &'a str,
    script: &'a str,
    server_url: &'a str,
}

/// The invite page. `{legal}` and `{style}` go first, before any value from the
/// config or the request: a value that holds such a placeholder stays text.
fn join_page_html(mode: Mode, values: &JoinPageValues<'_>) -> String {
    let (legal, style) = match mode {
        Mode::Hosted => (format!("\n{}", JOIN_LEGAL.trim_end()), format!("{JOIN_STYLE}{JOIN_LEGAL_STYLE}")),
        Mode::SelfHosted => (String::new(), JOIN_STYLE.to_owned()),
    };
    JOIN_PAGE
        .replace("{legal}", &legal)
        .replace("{style}", &style)
        .replace("{logo}", JOIN_LOGO)
        .replace("{api}", &html_escape(values.api))
        .replace("{page}", &html_escape(values.page))
        .replace("{return_to}", &html_escape(values.return_to))
        .replace("{script}", &html_escape(values.script))
        .replace("{server_url}", &html_escape(values.server_url))
}

#[derive(Debug, Deserialize)]
struct JoinQuery {
    #[serde(default)]
    return_to: Option<String>,
}

const JOIN_PAGE: &str = include_str!("join/join.html");
const JOIN_NOTICE: &str = include_str!("join/notice.html");
/// The look shared by every page of the invite flow, inlined (the policy allows no other style source).
const JOIN_STYLE: &str = include_str!("join/join.css");
/// The Graphrt mark, as in the landing page.
const JOIN_LOGO: &str = include_str!("join/logo.svg");
const JOIN_SCRIPT: &str = include_str!("join/join.js");
/// Links to Graphrt's privacy policy and terms, on the invite page of the hosted
/// server only: a self hosted server belongs to another organization, whose
/// terms are not Graphrt's. The page sends no referrer (`html_page`) and the
/// links say `noreferrer` too, so the page address never reaches graphrt.com.
const JOIN_LEGAL: &str = include_str!("join/legal.html");
/// The look of [`JOIN_LEGAL`], added to the page's style only with the links.
const JOIN_LEGAL_STYLE: &str = include_str!("join/legal.css");

async fn join_script() -> Response {
    let mut response = (StatusCode::OK, JOIN_SCRIPT).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/javascript; charset=utf-8"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    response
}

/// An HTML page with a strict policy: scripts and requests only to this
/// server, no frames, no referrer (the address holds the invite code).
fn html_page(status: StatusCode, body: String) -> Response {
    let mut response = (status, body).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; script-src 'self'; connect-src 'self'; style-src 'unsafe-inline'; \
base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
    );
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    response
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The loopback address of a native app (RFC 8252 section 7.3).
fn is_loopback_redirect(uri: &str) -> bool {
    let Some(rest) = uri.strip_prefix("http://") else { return false };
    let host_port = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = match host_port.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => host_port,
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]") && !rest.contains('@')
}

#[derive(Debug, Deserialize)]
struct LoginQuery {
    redirect_uri: String,
    state: String,
    code_challenge: String,
    #[serde(default)]
    code_challenge_method: Option<String>,
    #[serde(default, alias = "device_name")]
    device: Option<String>,
    /// A web client's id (`auth.web_clients`): when given, `redirect_uri` must be one of its own.
    #[serde(default)]
    client_id: Option<String>,
    /// The id of the provider (`/v1/info` lists them). Default: the first one.
    #[serde(default)]
    provider: Option<String>,
}

/// Start a sign in with an identity provider, for an app listening on a
/// loopback address or a web app registered in `auth.web_clients`.
async fn login(State(server): State<Arc<Server>>, ApiQuery(query): ApiQuery<LoginQuery>) -> ApiResult {
    if server.providers.is_empty() {
        return Err(
            ServerError::NotFound("this server has no identity provider: join with an invite code".into()).into()
        );
    }
    let index = match query.provider.as_deref() {
        None | Some("") => 0,
        Some(id) => server
            .providers
            .iter()
            .position(|p| p.id == id)
            .ok_or_else(|| ServerError::NotFound(format!("this server has no identity provider `{id}`")))?,
    };
    let provider =
        &server.providers.get(index).ok_or_else(|| ServerError::NotFound("no such provider".into()))?.provider;
    let web_client = server.web_client_of(&query.redirect_uri).map(|client| client.id.clone());
    // The server's own invite page signs in like a loopback app (PKCE, no secret).
    let own_page = query.redirect_uri == server.join_page_url();
    if let Some(wanted) = query.client_id.as_deref().filter(|id| !id.is_empty())
        && web_client.as_deref() != Some(wanted)
    {
        return Err(ServerError::BadRequest(format!("redirect_uri is not registered for the client `{wanted}`")).into());
    }
    if web_client.is_none() && !own_page && !is_loopback_redirect(&query.redirect_uri) {
        return Err(ServerError::BadRequest(
            "redirect_uri must be an http loopback address of the app, or a web address the server registered".into(),
        )
        .into());
    }
    if query.code_challenge_method.as_deref().unwrap_or("S256") != "S256"
        || !(43..=128).contains(&query.code_challenge.len())
    {
        return Err(ServerError::BadRequest("a PKCE S256 code_challenge is required".into()).into());
    }
    if query.state.is_empty() || query.state.len() > 256 {
        return Err(ServerError::BadRequest("state is 1 to 256 characters".into()).into());
    }
    let server_state = random_token()?;
    let nonce = random_token()?;
    let verifier = random_token()?;
    let url = provider.authorization_url(&server_state, &nonce, &verifier).await.map_err(ServerError::from)?;
    server.add_login(
        server_state,
        PendingLogin {
            provider: index,
            nonce,
            verifier,
            redirect_uri: query.redirect_uri,
            client_state: query.state,
            client_challenge: query.code_challenge,
            device: query.device.unwrap_or_default(),
            web_client,
            expires_ms: 0,
        },
    )?;
    Ok(Redirect::to(&url).into_response())
}

#[derive(Debug, Deserialize)]
struct CallbackQuery {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// The identity provider sends the browser back here.
async fn callback(State(server): State<Arc<Server>>, ApiQuery(query): ApiQuery<CallbackQuery>) -> ApiResult {
    let state = query.state.unwrap_or_default();
    let pending = server.logins.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&state);
    let Some(pending) = pending.filter(|p| p.expires_ms > now_ms()) else {
        return Err(ServerError::BadRequest(
            "this sign in expired or was already used: start again from the app".into(),
        )
        .into());
    };
    let back = |params: &[(&str, &str)]| -> ApiResult {
        let mut url = pending.redirect_uri.clone();
        url.push(if url.contains('?') { '&' } else { '?' });
        let query: Vec<String> = params.iter().map(|(k, v)| format!("{k}={}", form_encode(v))).collect();
        url.push_str(&query.join("&"));
        Ok(Redirect::to(&url).into_response())
    };
    if let Some(error) = query.error {
        return back(&[("error", &error), ("state", &pending.client_state)]);
    }
    let Some(code) = query.code else {
        return back(&[("error", "invalid_request"), ("state", &pending.client_state)]);
    };
    let Some(signer) = server.providers.get(pending.provider) else {
        return back(&[("error", "server_error"), ("state", &pending.client_state)]);
    };
    let claims = match signer.provider.exchange(&code, &pending.verifier, &pending.nonce).await {
        Ok(claims) => claims,
        Err(error) => {
            signer.provider.reset().await;
            server.record(
                Event::ok(Actor::system(), "auth.sign_in")
                    .outcome("failed")
                    .details(json!({ "provider": signer.id, "why": error.to_string() })),
            );
            return back(&[
                ("error", "access_denied"),
                ("error_description", "the sign in could not be checked"),
                ("state", &pending.client_state),
            ]);
        }
    };
    let Some(mut identity) = graphrt_console::roles::Identity::from_claims(&claims, &signer.groups_claim) else {
        return back(&[("error", "access_denied"), ("state", &pending.client_state)]);
    };
    if let Some(claim) = &signer.email_verified_claim
        && !claim_is_true(claims.get(claim))
    {
        // The provider does not vouch for this email (e.g. an admin set it freely).
        identity.email = None;
    }
    // Self hosted: the console's role rules say who may sign in at all.
    // Hosted: anyone, unless the rules narrow it (allowed domains, a default role).
    let rules = &server.config.auth.roles;
    let open_sign_up = server.config.mode == Mode::Hosted
        && rules.allowed_domains.is_empty()
        && rules.default_role.is_none()
        && rules.groups.is_empty();
    if !open_sign_up && server.config.server_role(&identity).is_none() {
        server.record(
            Event::ok(
                Actor { kind: "user".into(), id: identity.subject.clone(), email: identity.email.clone(), role: None },
                "auth.sign_in",
            )
            .outcome("denied"),
        );
        return back(&[
            ("error", "access_denied"),
            ("error_description", "this server does not let this account in"),
            ("state", &pending.client_state),
        ]);
    }
    let issuer = signer.issuer.as_str();
    let name = identity.name.clone().or_else(|| identity.email.clone()).unwrap_or_else(|| "Graphrt user".into());
    let upserted = server.accounts.upsert(NewIdentity {
        kind: AccountKind::Oidc,
        subject: format!("{issuer} {}", identity.subject),
        email: identity.email.clone(),
        name,
        groups: identity.groups.clone(),
    });
    let account = match upserted {
        Ok(account) => account,
        Err(ServerError::Forbidden(why)) => {
            // A disabled account: back to the app with the reason, like any refused sign in.
            server.record(
                Event::ok(
                    Actor {
                        kind: "user".into(),
                        id: identity.subject.clone(),
                        email: identity.email.clone(),
                        role: None,
                    },
                    "auth.sign_in",
                )
                .outcome("denied")
                .details(json!({ "provider": signer.id, "why": why })),
            );
            return back(&[
                ("error", "access_denied"),
                ("error_description", "this account is disabled"),
                ("state", &pending.client_state),
            ]);
        }
        Err(error) => return Err(error.into()),
    };
    server.record(Event::ok(actor(&account, None), "auth.sign_in"));
    let one_time = random_token()?;
    server.add_code(
        sha256_hex(one_time.as_bytes()),
        AuthCode {
            account: account.id.clone(),
            redirect_uri: pending.redirect_uri.clone(),
            challenge: pending.client_challenge.clone(),
            device: pending.device.clone(),
            web_client: pending.web_client.clone(),
            expires_ms: 0,
        },
    );
    back(&[("code", &one_time), ("state", &pending.client_state)])
}

/// `true`, or the text `true` (some providers send boolean claims as text).
fn claim_is_true(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => text.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

fn form_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(char::from(byte)),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[derive(Debug, Deserialize)]
#[serde(tag = "grant_type", rename_all = "snake_case")]
enum TokenRequest {
    AuthorizationCode {
        code: String,
        code_verifier: String,
        redirect_uri: String,
        /// A web client's id and secret (`client_secret_post`).
        #[serde(default)]
        client_id: Option<String>,
        #[serde(default)]
        client_secret: Option<String>,
    },
    RefreshToken {
        refresh_token: String,
    },
}

fn tokens(server: &Server, account: &Account, refresh: &str) -> ApiResult {
    let (access, expires_in) = server.access_token(&account.id, None)?;
    ok(json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": expires_in,
        "refresh_token": refresh,
        "account": account.public(),
    }))
}

/// Trade a sign in code or a refresh token for tokens.
async fn token(State(server): State<Arc<Server>>, request: Request) -> ApiResult {
    let ip = client_ip(&server, &request);
    if !server.sign_in_attempts.allow(&ip) {
        return Err(ServerError::TooMany("too many sign in attempts, wait a minute".into()).into());
    }
    let Json(body) = Json::<TokenRequest>::from_request_body(request).await?;
    match body {
        TokenRequest::AuthorizationCode { code, code_verifier, redirect_uri, client_id, client_secret } => {
            let entry = server
                .codes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&sha256_hex(code.as_bytes()));
            let entry = entry.filter(|c| c.expires_ms > now_ms()).ok_or_else(|| {
                ServerError::Unauthorized("this sign in code expired or was used: sign in again".into())
            })?;
            let challenge = graphrt_console::oidc::pkce_challenge(&code_verifier);
            if entry.redirect_uri != redirect_uri
                || !super::util::constant_time_eq(challenge.as_bytes(), entry.challenge.as_bytes())
            {
                return Err(ServerError::Unauthorized("the code verifier or redirect_uri does not match".into()).into());
            }
            if let Some(expected) = &entry.web_client
                && !server.web_client_authenticates(expected, client_id.as_deref(), client_secret.as_deref())
            {
                server.record(
                    Event::ok(Actor::system(), "auth.client").outcome("denied").details(json!({ "client": expected })),
                );
                return Err(ServerError::Unauthorized("the client id or client secret does not match".into()).into());
            }
            let refresh = server.accounts.sign_in(&entry.account, &entry.device)?;
            let account = server
                .accounts
                .get(&entry.account)
                .ok_or_else(|| ServerError::Unauthorized("no such account".into()))?;
            tokens(&server, &account, &refresh)
        }
        TokenRequest::RefreshToken { refresh_token } => {
            let (account, refresh) = server.accounts.refresh(&refresh_token).inspect_err(|error| {
                if error.to_string().contains("two places") {
                    server.record(Event::ok(Actor::system(), "auth.refresh_reuse").outcome("denied"));
                }
            })?;
            tokens(&server, &account, &refresh)
        }
    }
}

trait FromBody: Sized {
    async fn from_request_body(request: Request) -> Result<Self, ApiError>;
}

impl<T: serde::de::DeserializeOwned> FromBody for Json<T> {
    async fn from_request_body(request: Request) -> Result<Self, ApiError> {
        let bytes = axum::body::to_bytes(request.into_body(), MAX_BODY_BYTES)
            .await
            .map_err(|_| ServerError::BadRequest("the body is too large".into()))?;
        serde_json::from_slice(&bytes)
            .map(Json)
            .map_err(|error| ServerError::BadRequest(format!("the body is not valid: {error}")).into())
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScopedRequest {
    workspace: String,
}

/// An access token for one workspace (sync sessions need one).
async fn scoped(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<ScopedRequest>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    if caller.claims.ws.is_some() {
        return Err(ServerError::Forbidden("use an account access token to get a workspace token".into()).into());
    }
    let member = server.member(&caller, &body.workspace, Role::Viewer, "auth.scoped")?;
    let (token, expires_in) = server.access_token(&caller.account.id, Some(&member.workspace.id))?;
    ok(json!({ "access_token": token, "token_type": "Bearer", "expires_in": expires_in, "role": member.role }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LogoutRequest {
    refresh_token: String,
}

async fn logout(State(server): State<Arc<Server>>, ApiJson(body): ApiJson<LogoutRequest>) -> ApiResult {
    let ended = server.accounts.sign_out(&body.refresh_token)?;
    ok(json!({ "signed_out": ended }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeRequest {
    code: String,
}

/// What an invite is for, before redeeming it (the workspace name and the role).
async fn preview_invite(State(server): State<Arc<Server>>, request: Request) -> ApiResult {
    let ip = client_ip(&server, &request);
    if !server.sign_in_attempts.allow(&ip) {
        return Err(ServerError::TooMany("too many attempts, wait a minute".into()).into());
    }
    let Json(body) = Json::<CodeRequest>::from_request_body(request).await?;
    let code = extract_code(&body.code);
    let invalid = || ServerError::NotFound("this invite is not valid (used, expired or revoked)".into());
    let ws = super::workspaces::Workspaces::invite_target(code).ok_or_else(invalid)?;
    let workspace = server.workspaces.get(ws).ok_or_else(invalid)?;
    let hash = sha256_hex(code.as_bytes());
    let invite = workspace
        .invites
        .iter()
        .find(|i| i.matches(&hash) && i.usable(now_ms()) && server.invite_maker_may(&i.created_by))
        .ok_or_else(invalid)?;
    let inviter = server.accounts.get(&invite.created_by).map(|a| a.name);
    ok(json!({
        "workspace": { "id": workspace.id, "name": workspace.name },
        "role": invite.role,
        "invited_by": inviter,
        "needs_sign_in": !server.config.auth.invite_accounts(),
        "email": invite.email,
    }))
}

/// The code of an invite link (`.../join#<code>`) or the code itself.
fn extract_code(text: &str) -> &str {
    let text = text.trim();
    text.rsplit_once('#').map_or(text, |(_, code)| code).trim()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RedeemRequest {
    code: String,
    /// The name to show, for a new account made by the invite.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    device: Option<String>,
}

/// Join a workspace with an invite code. Signed in: the account joins.
/// Signed out (on servers where invite codes make accounts): a new account
/// is made and signed in.
async fn redeem_invite(State(server): State<Arc<Server>>, request: Request) -> ApiResult {
    let ip = client_ip(&server, &request);
    if !server.sign_in_attempts.allow(&ip) {
        return Err(ServerError::TooMany("too many attempts, wait a minute".into()).into());
    }
    let headers = request.headers().clone();
    let Json(body) = Json::<RedeemRequest>::from_request_body(request).await?;
    let code = extract_code(&body.code).to_owned();
    let max_members = super::workspaces::Workspaces::invite_target(&code)
        .map_or(server.config.limits.members_per_workspace, |ws| server.config.limits.members_in(ws));
    let signed_in = match bearer(&headers) {
        Some(token) => Some(server.caller_of(token)?),
        None => None,
    };
    // An invite of an account that was disabled or deleted is not usable: else a disabled
    // person would come back with a link they made before.
    if let Some(ws) = super::workspaces::Workspaces::invite_target(&code) {
        let hash = sha256_hex(code.as_bytes());
        let refused = server
            .workspaces
            .get(ws)
            .and_then(|w| w.invites.iter().find(|i| i.matches(&hash)).map(|i| i.created_by.clone()))
            .is_some_and(|maker| !server.invite_maker_may(&maker));
        if refused {
            return Err(ServerError::NotFound("this invite is not valid (used, expired or revoked)".into()).into());
        }
    }
    let (account, refresh) = match signed_in {
        Some(caller) => (caller.account, None),
        None => {
            if !server.config.auth.invite_accounts() {
                return Err(ServerError::Unauthorized("sign in first, then join with the invite".into()).into());
            }
            let name = super::workspaces::clean_name(body.name.as_deref().unwrap_or(""))
                .map_err(|_| ServerError::BadRequest("your name is needed (1 to 120 characters)".into()))?;
            // Check the invite before making an account for it.
            let ws = super::workspaces::Workspaces::invite_target(&code)
                .ok_or_else(|| ServerError::NotFound("this invite is not valid (used, expired or revoked)".into()))?;
            let hash = sha256_hex(code.as_bytes());
            let usable = server
                .workspaces
                .get(ws)
                .is_some_and(|w| w.invites.iter().any(|i| i.matches(&hash) && i.usable(now_ms()) && i.email.is_none()));
            if !usable {
                return Err(ServerError::NotFound("this invite is not valid (used, expired or revoked)".into()).into());
            }
            let account = server.accounts.upsert(NewIdentity {
                kind: AccountKind::Invite,
                subject: String::new(),
                email: None,
                name,
                groups: Vec::new(),
            })?;
            let refresh = server.accounts.sign_in(&account.id, body.device.as_deref().unwrap_or(""))?;
            server.record(Event::ok(actor(&account, None), "auth.invite_account"));
            (account, Some(refresh))
        }
    };
    let (workspace, role) = server.workspaces.redeem(&code, &account.id, account.email.as_deref(), max_members)?;
    if let Ok(files) = server.workspaces.files(&workspace.id) {
        files.record(Event::ok(actor(&account, Some(role)), "member.join").target(account.id.clone()));
    }
    server.membership_changed(&workspace.id, &account.id, Some(role));
    server.emit_event(&workspace.id, "member.joined", None, json!({ "account": account.public(), "role": role }));
    let mut answer = json!({
        "workspace": { "id": workspace.id, "name": workspace.name },
        "role": role,
        "account": account.public(),
    });
    if let Some(refresh) = refresh {
        let (access, expires_in) = server.access_token(&account.id, None)?;
        set(&mut answer, "refresh_token", json!(refresh));
        set(&mut answer, "access_token", json!(access));
        set(&mut answer, "expires_in", json!(expires_in));
    }
    ok(answer)
}

fn workspace_summary(workspace: &Workspace, role: Role) -> Value {
    json!({
        "id": workspace.id,
        "name": workspace.name,
        "role": role,
        "members": workspace.members.len(),
        "projects": workspace.projects.len(),
        "created_ms": workspace.created_ms,
        "managed_by": workspace.managed_by,
    })
}

async fn me(State(server): State<Arc<Server>>, headers: HeaderMap) -> ApiResult {
    let caller = server.caller(&headers)?;
    let workspaces: Vec<Value> =
        server.workspaces.of_account(&caller.account.id).iter().map(|(w, r)| workspace_summary(w, *r)).collect();
    let sign_ins: Vec<Value> = server
        .accounts
        .sign_ins(&caller.account.id)
        .into_iter()
        .map(|(device, created_ms, expires_ms)| json!({ "device": device, "created_ms": created_ms, "expires_ms": expires_ms }))
        .collect();
    ok(json!({
        "account": caller.account.public(),
        "workspaces": workspaces,
        "may_create_workspaces": server.may_create(&caller.account),
        "sign_ins": sign_ins,
    }))
}

impl Server {
    /// Whether `account` may create workspaces (hosted: within its quota;
    /// self hosted: when the role rules make it an operator or owner, or it owns a workspace).
    fn may_create(&self, account: &Account) -> bool {
        match self.config.mode {
            Mode::Hosted => self.workspaces.created_by(&account.id) < self.config.limits.workspaces_per_account,
            Mode::SelfHosted => {
                self.config.server_role(&account.identity()).is_some_and(|r| r >= Role::Operator)
                    || self.workspaces.of_account(&account.id).iter().any(|(_, role)| *role == Role::Owner)
            }
        }
    }
}

async fn list_workspaces(State(server): State<Arc<Server>>, headers: HeaderMap) -> ApiResult {
    let caller = server.caller(&headers)?;
    let list: Vec<Value> =
        server.workspaces.of_account(&caller.account.id).iter().map(|(w, r)| workspace_summary(w, *r)).collect();
    ok(json!({ "workspaces": list }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NameRequest {
    name: String,
}

async fn create_workspace(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<NameRequest>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    if !server.may_create(&caller.account) {
        server.record(Event::ok(actor(&caller.account, None), "workspace.create").outcome("denied").status(403));
        return Err(match server.config.mode {
            Mode::Hosted => ServerError::Limit(format!(
                "an account creates at most {} workspaces",
                server.config.limits.workspaces_per_account
            )),
            Mode::SelfHosted => ServerError::Forbidden("ask an owner of this server to create workspaces".into()),
        }
        .into());
    }
    let workspace = server.workspaces.create(&body.name, &caller.account.id)?;
    server.record(Event::ok(actor(&caller.account, None), "workspace.create").target(workspace.id.clone()));
    if let Ok(files) = server.workspaces.files(&workspace.id) {
        files.record(
            Event::ok(actor(&caller.account, Some(Role::Owner)), "workspace.create").target(workspace.id.clone()),
        );
    }
    let mut response = Json(workspace_summary(&workspace, Role::Owner)).into_response();
    *response.status_mut() = StatusCode::CREATED;
    Ok(response)
}

async fn get_workspace(State(server): State<Arc<Server>>, headers: HeaderMap, Path(ws): Path<String>) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Viewer, "workspace.read")?;
    let mut summary = workspace_summary(&member.workspace, member.role);
    set(&mut summary, "members_list", members_json(&server, &member.workspace));
    set(&mut summary, "projects_list", projects_json(&server, &member.workspace));
    ok(summary)
}

fn members_json(server: &Server, workspace: &Workspace) -> Value {
    Value::Array(
        workspace
            .members
            .iter()
            .map(|(id, member)| {
                let mut entry = server.accounts.get(id).map_or_else(|| json!({ "id": id, "name": id }), |a| a.public());
                set(&mut entry, "role", json!(member.role));
                set(&mut entry, "added_ms", json!(member.added_ms));
                entry
            })
            .collect(),
    )
}

fn projects_json(server: &Server, workspace: &Workspace) -> Value {
    Value::Array(
        workspace
            .projects
            .iter()
            .map(|(id, info)| {
                let online = server.rooms.get(&workspace.id, id).map(|room| room.people()).unwrap_or_default();
                json!({
                    "id": id,
                    "name": info.name,
                    "created_ms": info.created_ms,
                    "updated_ms": info.updated_ms,
                    "online": online,
                })
            })
            .collect(),
    )
}

async fn rename_workspace(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path(ws): Path<String>,
    ApiJson(body): ApiJson<NameRequest>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Owner, "workspace.rename")?;
    server.workspaces.rename(&ws, &body.name)?;
    member.files.record(Event::ok(actor(&caller.account, Some(member.role)), "workspace.rename").target(ws));
    ok(json!({ "renamed": true }))
}

async fn delete_workspace(State(server): State<Arc<Server>>, headers: HeaderMap, Path(ws): Path<String>) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Owner, "workspace.delete")?;
    // Each delete leaves a closure for billing: a day's deletes per account are bounded.
    if server.closures.enabled() && !server.workspace_deletes.allow(&caller.account.id) {
        return Err(ServerError::TooMany(format!(
            "an account deletes at most {WORKSPACE_DELETES_PER_DAY} workspaces a day, try again tomorrow"
        ))
        .into());
    }
    let closure =
        server.close_team(&ws, "the workspace was deleted by its owner", &format!("collab:{}", caller.account.id))?;
    for project in member.workspace.projects.keys() {
        server.rooms.close_now(&ws, project, "the workspace was deleted");
    }
    server.workspaces.delete(&ws)?;
    server.record(Event::ok(actor(&caller.account, Some(member.role)), "workspace.delete").target(ws.clone()));
    // A disable of the team that still waits, or failed, is not needed now.
    server.closures.supersede_waiting_disable(super::closures::OwnerKind::Team, &ws);
    server.send_closure_soon(closure);
    ok(json!({ "deleted": true }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManagerRequest {
    client_id: String,
    client_secret: String,
}

/// Put the workspace under a web client (`auth.web_clients`): an owner lets the app that made the
/// workspace for a team delete it when the team is removed there. The app proves it is that client
/// with its secret, so an owner cannot hand a workspace to an app that did not ask for it.
async fn set_manager(State(server): State<Arc<Server>>, Path(ws): Path<String>, request: Request) -> ApiResult {
    let ip = client_ip(&server, &request);
    let headers = request.headers().clone();
    let Json(body) = Json::<ManagerRequest>::from_request_body(request).await?;
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Owner, "workspace.manager")?;
    if !server.sign_in_attempts.allow(&ip) {
        return Err(ServerError::TooMany("too many attempts, wait a minute".into()).into());
    }
    if !server.web_client_authenticates(&body.client_id, Some(&body.client_id), Some(&body.client_secret)) {
        member.files.record(
            Event::ok(actor(&caller.account, Some(member.role)), "workspace.manager").outcome("denied").status(401),
        );
        return Err(ServerError::Unauthorized("the client id or client secret does not match".into()).into());
    }
    server.workspaces.set_manager(&ws, Some(&body.client_id))?;
    member.files.record(
        Event::ok(actor(&caller.account, Some(member.role)), "workspace.manager")
            .target(ws)
            .details(json!({ "client": body.client_id })),
    );
    ok(json!({ "managed_by": body.client_id }))
}

/// Take the workspace back from its web client: only its owners can delete it again.
async fn clear_manager(State(server): State<Arc<Server>>, headers: HeaderMap, Path(ws): Path<String>) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Owner, "workspace.manager")?;
    server.workspaces.set_manager(&ws, None)?;
    member.files.record(
        Event::ok(actor(&caller.account, Some(member.role)), "workspace.manager")
            .target(ws)
            .details(json!({ "client": Value::Null })),
    );
    ok(json!({ "managed_by": Value::Null }))
}

/// The id and secret of `Authorization: Basic` (RFC 7617), as a web client sends them.
fn basic_credentials(headers: &HeaderMap) -> Option<(String, String)> {
    use base64::Engine as _;
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let encoded = value.strip_prefix("Basic ").or_else(|| value.strip_prefix("basic "))?;
    let decoded = base64::engine::general_purpose::STANDARD.decode(encoded.trim()).ok()?;
    let (id, secret) = std::str::from_utf8(&decoded).ok()?.split_once(':')?;
    Some((id.to_owned(), secret.to_owned()))
}

/// Delete a workspace as the web client that manages it (`Authorization: Basic <client id>:<client
/// secret>`), with no person signed in: the app removes the workspace of a team it removed.
///
/// A client deletes only what is its own: a workspace an owner put under it
/// (`PUT /v1/workspaces/{ws}/manager`) or one of its `adopted_workspaces` in the config. Any other
/// workspace is refused (403), and one that does not exist is 404, so the app can tell "already
/// gone" from "not mine".
async fn delete_managed_workspace(
    State(server): State<Arc<Server>>,
    Path(ws): Path<String>,
    request: Request,
) -> ApiResult {
    let ip = client_ip(&server, &request);
    if !server.sign_in_attempts.allow(&ip) {
        return Err(ServerError::TooMany("too many attempts, wait a minute".into()).into());
    }
    let credentials = basic_credentials(request.headers());
    let client = credentials
        .as_ref()
        .filter(|(id, secret)| server.web_client_authenticates(id, Some(id), Some(secret)))
        .and_then(|(id, _)| server.config.auth.web_clients.iter().find(|client| client.id == *id));
    let Some(client) = client else {
        server.record(Event::ok(Actor::system(), "auth.client").outcome("denied").status(401).target(ws));
        return Err(ServerError::Unauthorized("the client id or client secret does not match".into()).into());
    };
    let by = || Actor { kind: "client".into(), id: client.id.clone(), email: None, role: None };
    if !is_id(&ws, "ws_") {
        return Err(ServerError::NotFound("no such workspace".into()).into());
    }
    let Some(workspace) = server.workspaces.get(&ws) else {
        return Err(ServerError::NotFound("no such workspace".into()).into());
    };
    let managed =
        workspace.managed_by.as_deref() == Some(client.id.as_str()) || client.adopted_workspaces.contains(&ws);
    if !managed {
        server.record(Event::ok(by(), "workspace.delete").outcome("denied").status(403).target(ws));
        return Err(ServerError::Forbidden("this workspace is not managed by this client".into()).into());
    }
    let closure = server.close_team(&ws, "the team was removed", &format!("collab:client:{}", client.id))?;
    for project in workspace.projects.keys() {
        server.rooms.close_now(&ws, project, "the workspace was deleted");
    }
    server.workspaces.delete(&ws)?;
    server.record(Event::ok(by(), "workspace.delete").target(ws.clone()));
    server.closures.supersede_waiting_disable(super::closures::OwnerKind::Team, &ws);
    server.send_closure_soon(closure);
    ok(json!({ "deleted": true }))
}

async fn list_members(State(server): State<Arc<Server>>, headers: HeaderMap, Path(ws): Path<String>) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Viewer, "member.list")?;
    ok(json!({ "members": members_json(&server, &member.workspace) }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RoleRequest {
    role: Role,
}

async fn set_member(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path((ws, account)): Path<(String, String)>,
    ApiJson(body): ApiJson<RoleRequest>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Owner, "member.role")?;
    // Only existing members change role here: new people join with an invite.
    if !member.workspace.members.contains_key(&account) {
        return Err(ServerError::NotFound("not a member: invite them".into()).into());
    }
    server.workspaces.set_role(&ws, &account, body.role, &caller.account.id, server.config.limits.members_in(&ws))?;
    member.files.record(
        Event::ok(actor(&caller.account, Some(member.role)), "member.role")
            .target(account.clone())
            .details(json!({ "role": body.role })),
    );
    server.membership_changed(&ws, &account, Some(body.role));
    ok(json!({ "role": body.role }))
}

async fn remove_member(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path((ws, account)): Path<(String, String)>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    // Anyone may leave. Removing someone else takes an owner.
    let min = if account == caller.account.id { Role::Viewer } else { Role::Owner };
    let member = server.member(&caller, &ws, min, "member.remove")?;
    server.workspaces.remove_member(&ws, &account)?;
    member.files.record(Event::ok(actor(&caller.account, Some(member.role)), "member.remove").target(account.clone()));
    server.membership_changed(&ws, &account, None);
    ok(json!({ "removed": true }))
}

async fn list_invites(State(server): State<Arc<Server>>, headers: HeaderMap, Path(ws): Path<String>) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Owner, "invite.list")?;
    let now = now_ms();
    let invites: Vec<Value> =
        member.workspace.invites.iter().filter(|i| i.usable(now)).map(super::workspaces::Invite::public).collect();
    ok(json!({ "invites": invites }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InviteRequest {
    role: Role,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    max_uses: Option<u32>,
    #[serde(default)]
    expires_hours: Option<u64>,
}

async fn create_invite(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path(ws): Path<String>,
    ApiJson(body): ApiJson<InviteRequest>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Owner, "invite.create")?;
    let (invite, code) = server.workspaces.invite(
        &ws,
        body.role,
        body.email,
        body.max_uses.unwrap_or(1),
        body.expires_hours.unwrap_or(DEFAULT_INVITE_HOURS),
        &caller.account.id,
    )?;
    member.files.record(
        Event::ok(actor(&caller.account, Some(member.role)), "invite.create")
            .target(invite.id.clone())
            .details(json!({ "role": invite.role, "max_uses": invite.max_uses, "email": invite.email })),
    );
    let mut answer = invite.public();
    set(&mut answer, "code", json!(code));
    set(&mut answer, "link", json!(server.invite_link(&code)));
    let mut response = Json(answer).into_response();
    *response.status_mut() = StatusCode::CREATED;
    Ok(response)
}

async fn revoke_invite(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path((ws, invite)): Path<(String, String)>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Owner, "invite.revoke")?;
    server.workspaces.revoke_invite(&ws, &invite)?;
    member.files.record(Event::ok(actor(&caller.account, Some(member.role)), "invite.revoke").target(invite));
    ok(json!({ "revoked": true }))
}

async fn list_projects(State(server): State<Arc<Server>>, headers: HeaderMap, Path(ws): Path<String>) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Viewer, "project.list")?;
    ok(json!({ "projects": projects_json(&server, &member.workspace) }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewProject {
    name: String,
    /// The first content (sections), e.g. a project shared from the app.
    #[serde(default)]
    content: Option<serde_json::Map<String, Value>>,
}

async fn create_project(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path(ws): Path<String>,
    ApiJson(body): ApiJson<NewProject>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Operator, "project.create")?;
    let project =
        server.workspaces.add_project(&ws, &body.name, &caller.account.id, server.config.limits.projects_in(&ws))?;
    if let Some(content) = body.content {
        let room = server.rooms.get_or_open(&ws, &project, member.files.project_dir(&project))?;
        let result = room.replace_json(&content, &caller.account.name);
        server.rooms.close_when_idle(&room);
        if let Err(error) = result {
            let _undo = server.workspaces.remove_project(&ws, &project);
            server.rooms.close_now(&ws, &project, "");
            let _cleanup = std::fs::remove_dir_all(member.files.project_dir(&project));
            return Err(error.into());
        }
    }
    member.files.record(Event::ok(actor(&caller.account, Some(member.role)), "project.create").target(project.clone()));
    let mut response = Json(json!({ "id": project, "name": body.name.trim() })).into_response();
    *response.status_mut() = StatusCode::CREATED;
    Ok(response)
}

fn version_number(text: &str) -> ServerResult<u64> {
    text.parse().map_err(|_| ServerError::NotFound("no such version".into()))
}

fn check_project(member: &Member, project: &str) -> ServerResult<()> {
    if !is_id(project, "pr_") || !member.workspace.projects.contains_key(project) {
        return Err(ServerError::NotFound("no such project".into()));
    }
    Ok(())
}

async fn get_project(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path((ws, project)): Path<(String, String)>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Viewer, "project.read")?;
    check_project(&member, &project)?;
    let room = server.rooms.get_or_open(&ws, &project, member.files.project_dir(&project))?;
    let content = room.json();
    let online = room.people();
    if room.peers() == 0 {
        server.rooms.close_when_idle(&room);
    }
    let info = member.workspace.projects.get(&project);
    ok(json!({
        "id": project,
        "name": info.map(|i| i.name.clone()),
        "updated_ms": info.map(|i| i.updated_ms),
        "online": online,
        "content": content,
        "role": member.role,
    }))
}

async fn rename_project(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path((ws, project)): Path<(String, String)>,
    ApiJson(body): ApiJson<NameRequest>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Operator, "project.rename")?;
    check_project(&member, &project)?;
    server.workspaces.rename_project(&ws, &project, &body.name)?;
    member.files.record(Event::ok(actor(&caller.account, Some(member.role)), "project.rename").target(project));
    ok(json!({ "renamed": true }))
}

async fn delete_project(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path((ws, project)): Path<(String, String)>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Owner, "project.delete")?;
    check_project(&member, &project)?;
    server.rooms.close_now(&ws, &project, "the project was deleted");
    server.workspaces.remove_project(&ws, &project)?;
    let dir = member.files.project_dir(&project);
    if let Err(error) = std::fs::remove_dir_all(&dir)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("warning: collab: cannot remove {}: {error}", dir.display());
    }
    member.files.record(Event::ok(actor(&caller.account, Some(member.role)), "project.delete").target(project));
    ok(json!({ "deleted": true }))
}

async fn list_versions(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path((ws, project)): Path<(String, String)>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Viewer, "version.list")?;
    check_project(&member, &project)?;
    ok(json!({ "versions": room::versions(&member.files.project_dir(&project))? }))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LabelRequest {
    #[serde(default)]
    label: String,
}

async fn save_version(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path((ws, project)): Path<(String, String)>,
    ApiJson(body): ApiJson<LabelRequest>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Operator, "version.save")?;
    check_project(&member, &project)?;
    let room = server.rooms.get_or_open(&ws, &project, member.files.project_dir(&project))?;
    let version = room.save_version(&body.label, &caller.account.name)?;
    room.broadcast_all(Frame::Control(Control::VersionSaved {
        version: version.version,
        label: version.label.clone(),
        by: caller.account.name.clone(),
    }));
    if room.peers() == 0 {
        server.rooms.close_when_idle(&room);
    }
    server.emit_event(
        &ws,
        "version.saved",
        Some(&project),
        json!({ "version": version.version, "label": version.label, "by": caller.account.name }),
    );
    member.files.record(
        Event::ok(actor(&caller.account, Some(member.role)), "version.save")
            .target(project)
            .details(json!({ "version": version.version, "label": version.label })),
    );
    ok(serde_json::to_value(version).map_err(|e| ServerError::Internal(e.to_string()))?)
}

async fn get_version(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path((ws, project, version)): Path<(String, String, String)>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Viewer, "version.read")?;
    check_project(&member, &project)?;
    let version = version_number(&version)?;
    let doc = room::version_doc(&member.files.project_dir(&project), version)?;
    ok(json!({ "version": version, "content": doc.to_json() }))
}

/// Make the project equal an earlier version. The restore is an edit like
/// any other: people editing at the same time merge with it, and it can be undone
/// by restoring the version before it.
async fn restore_version(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path((ws, project, version)): Path<(String, String, String)>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Operator, "version.restore")?;
    check_project(&member, &project)?;
    let version = version_number(&version)?;
    let dir = member.files.project_dir(&project);
    let content = room::version_doc(&dir, version)?.to_json();
    let Value::Object(content) = content else {
        return Err(ServerError::Internal("a version is not an object".into()).into());
    };
    let room = server.rooms.get_or_open(&ws, &project, dir)?;
    // Keep what was there before as a version too, so the restore can be undone.
    room.save_version(&format!("before restoring version {version}"), &caller.account.name)?;
    let changed = room.replace_json(&content, &caller.account.name)?;
    if room.peers() == 0 {
        server.rooms.close_when_idle(&room);
    }
    if changed {
        server.workspaces.touch_project(&ws, &project);
        server.project_changed(&ws, &project, &caller.account.id);
    }
    member.files.record(
        Event::ok(actor(&caller.account, Some(member.role)), "version.restore")
            .target(project)
            .details(json!({ "version": version })),
    );
    ok(json!({ "restored": version, "changed": changed }))
}

async fn audit(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path(ws): Path<String>,
    ApiQuery(query): ApiQuery<graphrt_console::audit::Query>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Owner, "audit.read")?;
    let page = member.files.audit.query(&query).map_err(ServerError::from)?;
    ok(serde_json::to_value(page).map_err(|e| ServerError::Internal(e.to_string()))?)
}

async fn list_secrets(State(server): State<Arc<Server>>, headers: HeaderMap, Path(ws): Path<String>) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Owner, "secret.list")?;
    let secrets = member.files.secrets.list().map_err(ServerError::from)?;
    let list: Vec<Value> = secrets
        .into_iter()
        .map(|s| json!({ "name": s.name, "updated_ms": s.updated_ms, "updated_by": s.updated_by }))
        .collect();
    ok(json!({ "secrets": list, "can_set": member.files.secrets.has_key() }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretRequest {
    value: String,
}

async fn set_secret(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path((ws, name)): Path<(String, String)>,
    ApiJson(body): ApiJson<SecretRequest>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Owner, "secret.set")?;
    let existed = member.files.secrets.set(&name, &body.value, &caller.account.name).map_err(ServerError::from)?;
    member.files.record(Event::ok(actor(&caller.account, Some(member.role)), "secret.set").target(name));
    ok(json!({ "replaced": existed }))
}

async fn remove_secret(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path((ws, name)): Path<(String, String)>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Owner, "secret.remove")?;
    let existed = member.files.secrets.remove(&name).map_err(ServerError::from)?;
    member.files.record(Event::ok(actor(&caller.account, Some(member.role)), "secret.remove").target(name));
    ok(json!({ "removed": existed }))
}

async fn list_services(State(server): State<Arc<Server>>, headers: HeaderMap, Path(ws): Path<String>) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Viewer, "service.list")?;
    #[cfg(feature = "services")]
    let list = server.services.list(&member.workspace);
    #[cfg(not(feature = "services"))]
    let list: Vec<Value> = {
        let _ = &member;
        Vec::new()
    };
    ok(json!({ "services": list }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(not(feature = "services"), allow(dead_code))]
struct GrantRequest {
    enabled: bool,
    #[serde(default)]
    secrets: Vec<String>,
}

async fn grant_service(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path((ws, plugin, service)): Path<(String, String, String)>,
    ApiJson(body): ApiJson<GrantRequest>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Owner, "service.grant")?;
    #[cfg(feature = "services")]
    {
        let grant = server.services.grant(
            &server,
            &member.workspace,
            &plugin,
            &service,
            body.enabled,
            body.secrets,
            &caller.account.name,
        )?;
        member.files.record(
            Event::ok(actor(&caller.account, Some(member.role)), "service.grant")
                .target(format!("{plugin}/{service}"))
                .details(json!({ "enabled": grant.enabled, "secrets": grant.secrets })),
        );
        ok(serde_json::to_value(grant).map_err(|e| ServerError::Internal(e.to_string()))?)
    }
    #[cfg(not(feature = "services"))]
    {
        let _ = (member, plugin, service, body);
        Err(ServerError::NotFound("this server has no plugin services".into()).into())
    }
}

async fn call_service(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path((ws, plugin, service)): Path<(String, String, String)>,
    ApiJson(input): ApiJson<Value>,
) -> ApiResult {
    let caller = server.caller(&headers)?;
    let member = server.member(&caller, &ws, Role::Viewer, "service.call")?;
    #[cfg(feature = "services")]
    {
        let output = server
            .services
            .call(&server, &member.workspace, member.role, &member.files, &caller.account, &plugin, &service, input)
            .await?;
        ok(output)
    }
    #[cfg(not(feature = "services"))]
    {
        let _ = (member, plugin, service, input);
        Err(ServerError::NotFound("this server has no plugin services".into()).into())
    }
}

/// The access token of a sync request: `Authorization: Bearer`, else the
/// `bearer.<token>` WebSocket subprotocol (browsers cannot set headers).
fn sync_token(headers: &HeaderMap) -> Option<String> {
    if let Some(token) = bearer(headers) {
        return Some(token.to_owned());
    }
    headers
        .get_all(header::SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .find_map(|p| p.strip_prefix(BEARER_SUBPROTOCOL_PREFIX))
        .map(str::to_owned)
}

/// Open a sync session (WebSocket) on a project.
async fn sync_session(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Path((ws, project)): Path<(String, String)>,
    upgrade: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> ApiResult {
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let allowed = origin == server.public.origin || server.config.allowed_origins.iter().any(|o| o == origin);
        if !allowed {
            return Err(ServerError::Forbidden("this web origin may not open sync sessions".into()).into());
        }
    }
    let token = sync_token(&headers).ok_or_else(|| ServerError::Unauthorized("sign in first".into()))?;
    let caller = server.caller_of(&token)?;
    if caller.claims.ws.as_deref() != Some(ws.as_str()) {
        return Err(ServerError::Unauthorized("a sync session needs an access token for this workspace".into()).into());
    }
    let member = match server.member(&caller, &ws, Role::Viewer, "project.join") {
        Ok(member) => member,
        Err(error) => {
            server.record(
                Event::ok(actor(&caller.account, None), "project.join")
                    .target(format!("{ws}/{project}"))
                    .outcome("denied")
                    .status(error.status()),
            );
            return Err(error.into());
        }
    };
    check_project(&member, &project)?;
    let upgrade = upgrade.map_err(|_| {
        ServerError::BadRequest(
            "this route opens a WebSocket: send an upgrade request (protocol graphrt-collab.v1)".into(),
        )
    })?;
    server.begin_session(&caller.account.id)?;
    let room = match server.rooms.get_or_open(&ws, &project, member.files.project_dir(&project)) {
        Ok(room) => room,
        Err(error) => {
            server.end_session(&caller.account.id);
            return Err(error.into());
        }
    };
    let session = sync::Session {
        account: caller.account.clone(),
        role: member.role,
        workspace: ws,
        project,
        expires_secs: caller.claims.exp,
        room,
    };
    let max = server.config.limits.max_message_bytes;
    let failed = Arc::clone(&server);
    let account = caller.account.id.clone();
    let running = Arc::clone(&server);
    Ok(upgrade
        .protocols([SUBPROTOCOL])
        .max_message_size(max)
        .max_frame_size(max)
        .on_failed_upgrade(move |_| failed.end_session(&account))
        .on_upgrade(move |socket| sync::run(running, socket, session))
        .into_response())
}

impl super::room::Room {
    /// Make the project equal `content` as an edit of `editor`: stored and sent to everyone.
    ///
    /// @returns Whether anything changed.
    /// @throws ServerError - `BadRequest` for content that nests too deep, `Limit` over the size limit.
    pub fn replace_json(&self, content: &serde_json::Map<String, Value>, editor: &str) -> ServerResult<bool> {
        let scratch = crate::ProjectDoc::new();
        scratch.apply_update(&self.encode_state()).map_err(|e| ServerError::Internal(e.to_string()))?;
        let update = scratch.apply_json(content).map_err(|e| ServerError::BadRequest(e.to_string()))?;
        match update {
            Some(update) => self.apply(None, editor, &update).map(|applied| applied == super::room::Applied::Yes),
            None => Ok(false),
        }
    }
}

impl Server {
    /// Keep a closure of team `ws` for billing, before the workspace goes (nothing is kept
    /// without billing). A closure that cannot be written stops the delete.
    ///
    /// @throws ServerError::Io - When the closure cannot be written.
    fn close_team(&self, ws: &str, reason: &str, requested_by: &str) -> ServerResult<Option<String>> {
        let closure = self.closures.enqueue(
            super::closures::OwnerKind::Team,
            ws,
            super::closures::ClosureAction::Delete,
            reason,
            requested_by,
        )?;
        Ok(closure.map(|closure| closure.id))
    }

    /// Send closure `id` in the background: the answer of the request does not wait for billing.
    fn send_closure_soon(self: &Arc<Self>, id: Option<String>) {
        let Some(id) = id else { return };
        let server = Arc::clone(self);
        tokio::spawn(async move {
            server.send_closure_now(&id).await;
        });
    }
}

// ---------------------------------------------------------------- the operator's admin API

/// Who signed an admin request.
struct AdminCaller {
    client: String,
    access: super::config::AdminAccess,
    actor: String,
    request_id: String,
    reason: String,
}

impl AdminCaller {
    /// The audit actor: the client, with the person it acts for.
    fn actor(&self) -> Actor {
        Actor { kind: "admin".into(), id: self.client.clone(), email: Some(self.actor.clone()), role: None }
    }

    fn event(&self, action: &str) -> Event {
        let mut details = json!({ "request_id": self.request_id });
        if !self.reason.is_empty() {
            set(&mut details, "reason", json!(self.reason));
        }
        Event::ok(self.actor(), action).details(details)
    }
}

/// Checks the signature of an admin request (see `admin.rs`). On a server without admin
/// clients the route does not exist (404, like any unknown route). A refused request is written
/// to the audit log and counted against the address, like a failed sign in; an accepted one is not.
fn admin_caller(server: &Server, request: &Request) -> Result<AdminCaller, ApiError> {
    admin_caller_with(server, request, b"")
}

/// [`admin_caller`] for a request with a body (`body`, which the signature covers).
fn admin_caller_with(server: &Server, request: &Request, body: &[u8]) -> Result<AdminCaller, ApiError> {
    if !server.admin_enabled() {
        return Err(ServerError::NotFound("no such route".into()).into());
    }
    let header = |name: &str| {
        request.headers().get(name).and_then(|value| value.to_str().ok()).map(str::trim).unwrap_or_default().to_owned()
    };
    let signed = super::admin::Signed {
        client: header("x-admin-client"),
        timestamp: header("x-admin-timestamp"),
        actor: header("x-admin-actor"),
        request_id: header("x-admin-request-id"),
        reason: header("x-admin-reason"),
        signature: header("x-admin-signature"),
    };
    // The path as the client sent it: under a path prefix of the public URL (`/collab`) the
    // router has already cut the prefix off `uri()`, so it is put back.
    let uri = request.uri();
    let path_and_query =
        format!("{}{}", server.public.prefix, uri.path_and_query().map_or_else(|| uri.path(), |pq| pq.as_str()));
    // The signature covers the body (empty for the reads).
    match super::admin::verify(
        &server.admin_clients,
        &signed,
        request.method().as_str(),
        &path_and_query,
        body,
        now_ms() / 1000,
    ) {
        Ok(client) => Ok(AdminCaller {
            client: client.id.clone(),
            access: client.access,
            actor: signed.actor,
            request_id: signed.request_id,
            reason: super::admin::decode_reason(&signed.reason),
        }),
        Err(refusal) => {
            // Only refusals count against the address (the limit of failed sign ins), so a
            // client that signs correctly is never slowed down by it.
            let ip = client_ip(server, request);
            if !server.sign_in_attempts.allow(&ip) {
                return Err(ServerError::TooMany("too many attempts, wait a minute".into()).into());
            }
            let (status, error) = match refusal {
                super::admin::Refusal::Malformed(why) => (400, ServerError::BadRequest(why.into())),
                super::admin::Refusal::Unauthorized => {
                    (401, ServerError::Unauthorized("the admin signature does not verify".into()))
                }
            };
            server.record(Event::ok(Actor::system(), "admin.auth").outcome("denied").status(status).target(ip));
            Err(error.into())
        }
    }
}

#[derive(Debug, Deserialize)]
struct AdminPage {
    cursor: Option<String>,
    limit: Option<usize>,
}

async fn admin_stats(State(server): State<Arc<Server>>, request: Request) -> ApiResult {
    let caller = admin_caller(&server, &request)?;
    server.record(caller.event("admin.stats"));
    ok(server.admin_stats(now_ms()))
}

async fn admin_accounts(
    State(server): State<Arc<Server>>,
    Query(page): Query<AdminPage>,
    request: Request,
) -> ApiResult {
    let caller = admin_caller(&server, &request)?;
    server.record(caller.event("admin.accounts.list"));
    ok(server.admin_accounts(page.cursor.as_deref(), super::admin::page_size(page.limit)))
}

async fn admin_workspaces(
    State(server): State<Arc<Server>>,
    Query(page): Query<AdminPage>,
    request: Request,
) -> ApiResult {
    let caller = admin_caller(&server, &request)?;
    server.record(caller.event("admin.workspaces.list"));
    ok(server.admin_workspaces(page.cursor.as_deref(), super::admin::page_size(page.limit)))
}

async fn admin_account(State(server): State<Arc<Server>>, Path(id): Path<String>, request: Request) -> ApiResult {
    let caller = admin_caller(&server, &request)?;
    let found = server.admin_account(&id);
    let event = caller.event("admin.accounts.get").target(id);
    server.record(if found.is_ok() { event } else { event.status(404) });
    ok(found?)
}

/// The body of an admin request that has one, and the request without it.
async fn split_body(request: Request) -> Result<(Request, axum::body::Bytes), ApiError> {
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, MAX_BODY_BYTES)
        .await
        .map_err(|_| ServerError::BadRequest("the body is too large".into()))?;
    Ok((Request::from_parts(parts, axum::body::Body::empty()), bytes))
}

/// A client that may change things (`access: close`), else 403 in the audit log.
fn may_close(server: &Server, caller: &AdminCaller, action: &str, target: &str) -> Result<(), ApiError> {
    if caller.access == super::config::AdminAccess::Close {
        return Ok(());
    }
    server.record(caller.event(action).target(target.to_owned()).outcome("denied").status(403));
    Err(ServerError::Forbidden("this admin client may only read (access: read)".into()).into())
}

/// `POST /v1/admin/accounts/{id}/{disable,enable,delete}`.
async fn admin_account_action(
    State(server): State<Arc<Server>>,
    Path((id, action)): Path<(String, String)>,
    request: Request,
) -> ApiResult {
    let (request, body) = split_body(request).await?;
    let caller = admin_caller_with(&server, &request, &body)?;
    let action = match action.as_str() {
        "disable" => super::admin::AccountAction::Disable,
        "enable" => super::admin::AccountAction::Enable,
        "delete" => super::admin::AccountAction::Delete,
        _ => return Err(ServerError::NotFound("no such route".into()).into()),
    };
    let audit_action = format!("admin.accounts.{}", action.name());
    let wanted: super::admin::AccountActionRequest = if body.is_empty() {
        super::admin::AccountActionRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|error| ServerError::BadRequest(format!("the body is not valid: {error}")))?
    };
    if !wanted.dry_run {
        may_close(&server, &caller, &audit_action, &id)?;
    }
    let by = super::admin::Requester {
        client: caller.client.clone(),
        actor: caller.actor.clone(),
        reason: caller.reason.clone(),
        partial: std::sync::Arc::default(),
    };
    // On its own task: when the caller goes away while billing is waited for, the change and
    // its audit entry still finish.
    let running = Arc::clone(&server);
    let task = tokio::spawn(async move {
        let result = running.admin_account_action(&id, action, &wanted, &by).await;
        let mut event = caller.event(&audit_action).target(id);
        if let Some(details) = event.details.as_object_mut() {
            details.insert("dry_run".into(), json!(wanted.dry_run));
        }
        // A delete that stopped half way is not a refusal: its entry has outcome partial and
        // says what it changed (the teams it left).
        let partial = by.partial.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        match (&result, partial) {
            (Ok(_), _) => running.record(event),
            (Err(error), Some(changed)) => {
                if let (Some(details), Some(changed)) = (event.details.as_object_mut(), changed.as_object()) {
                    details.extend(changed.clone());
                }
                running.record(event.outcome("partial").status(error.status()));
            }
            (Err(error), None) => running.record(event.outcome("denied").status(error.status())),
        }
        result
    });
    let result = task.await.map_err(|error| ServerError::Internal(format!("the admin action stopped: {error}")))?;
    ok(result?)
}

/// `POST /v1/admin/closures`: close an owner at billing (a team the person alone owns, owners
/// removed before billing was configured).
async fn admin_close_owner(State(server): State<Arc<Server>>, request: Request) -> ApiResult {
    let (request, body) = split_body(request).await?;
    let caller = admin_caller_with(&server, &request, &body)?;
    let wanted: super::admin::CloseOwnerRequest = serde_json::from_slice(&body)
        .map_err(|error| ServerError::BadRequest(format!("the body is not valid: {error}")))?;
    if !wanted.dry_run {
        may_close(&server, &caller, "admin.closures.create", &wanted.owner_id)?;
    }
    let by = super::admin::Requester {
        client: caller.client.clone(),
        actor: caller.actor.clone(),
        reason: caller.reason.clone(),
        partial: std::sync::Arc::default(),
    };
    let running = Arc::clone(&server);
    let task = tokio::spawn(async move {
        let result = running.admin_close_owner(&wanted, &by).await;
        let mut event = caller.event("admin.closures.create").target(wanted.owner_id.clone());
        if let Some(details) = event.details.as_object_mut() {
            details.insert("dry_run".into(), json!(wanted.dry_run));
            details.insert("action".into(), json!(wanted.action));
        }
        running.record(match &result {
            Ok(_) => event,
            Err(error) => event.outcome("denied").status(error.status()),
        });
        result
    });
    let result = task.await.map_err(|error| ServerError::Internal(format!("the admin action stopped: {error}")))?;
    ok(result?)
}

#[derive(Debug, Deserialize)]
struct ClosureQuery {
    state: Option<super::closures::ClosureState>,
}

/// `GET /v1/admin/closures?state=pending`: what billing was told, and what still waits.
async fn admin_closures(
    State(server): State<Arc<Server>>,
    ApiQuery(query): ApiQuery<ClosureQuery>,
    request: Request,
) -> ApiResult {
    let caller = admin_caller(&server, &request)?;
    server.record(caller.event("admin.closures.list"));
    ok(server.admin_closures(query.state))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RetryRequest {
    /// One closure, else every waiting one.
    #[serde(default)]
    id: Option<String>,
}

/// `POST /v1/admin/closures/retry`: send waiting closures now, without waiting for their pause.
async fn admin_retry_closures(State(server): State<Arc<Server>>, request: Request) -> ApiResult {
    let (request, body) = split_body(request).await?;
    let caller = admin_caller_with(&server, &request, &body)?;
    may_close(&server, &caller, "admin.closures.retry", "closures")?;
    let wanted: RetryRequest = if body.is_empty() {
        RetryRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|error| ServerError::BadRequest(format!("the body is not valid: {error}")))?
    };
    if let Some(id) = &wanted.id {
        let Some(closure) = server.closures.get(id) else {
            return Err(ServerError::NotFound("no such closure".into()).into());
        };
        // Not for an account that is open here: it would close an account someone enabled.
        let open_here = closure.owner_kind == super::closures::OwnerKind::Account
            && server.accounts.get(&closure.owner_id).is_some_and(|a| !a.disabled);
        if open_here {
            return Err(ServerError::Conflict(
                "this closure belongs to an account that is open here: disable or delete the account instead".into(),
            )
            .into());
        }
        // A failed closure named by its id is sent again (billing is idempotent per owner).
        server.closures.requeue_failed(id)?;
    }
    server.record(caller.event("admin.closures.retry").target(wanted.id.clone().unwrap_or_else(|| "all".into())));
    // On its own task, and each answer goes to the audit log as it comes: a caller that goes
    // away does not cut the pass off, nor lose what billing answered.
    let running = Arc::clone(&server);
    let task = tokio::spawn(async move {
        running.closures.send(wanted.id.as_deref(), true, |closure| running.record_closure(closure)).await
    });
    let outcomes = task.await.map_err(|error| ServerError::Internal(format!("the retry stopped: {error}")))?;
    let items: Vec<Value> = outcomes.iter().map(|outcome| super::admin::closure_json(&outcome.closure)).collect();
    ok(json!({ "billing_configured": server.closures.enabled(), "sent": items }))
}

async fn admin_workspace(State(server): State<Arc<Server>>, Path(ws): Path<String>, request: Request) -> ApiResult {
    let caller = admin_caller(&server, &request)?;
    if !is_id(&ws, "ws_") {
        return Err(ServerError::NotFound("no such workspace".into()).into());
    }
    let found = server.admin_workspace(&ws);
    let event = caller.event("admin.workspaces.get").target(ws);
    server.record(if found.is_ok() { event } else { event.status(404) });
    ok(found?)
}

impl super::workspaces::Workspaces {
    /// Every workspace id and name.
    pub fn all(&self) -> Vec<(String, String)> {
        let mut ids: Vec<(String, String)> = Vec::new();
        for id in self.ids() {
            if let Some(w) = self.get(&id) {
                ids.push((w.id, w.name));
            }
        }
        ids
    }
}

/// Close every session of `account` (an account disabled by the server's admin).
pub fn disconnect(server: &Server, account: &str) {
    server.close_sessions_of(account, "this account was disabled");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_redirects_only() {
        assert!(is_loopback_redirect("http://127.0.0.1:53111/callback"));
        assert!(is_loopback_redirect("http://localhost:8000/cb"));
        assert!(is_loopback_redirect("http://[::1]:9/x"));
        assert!(!is_loopback_redirect("https://127.0.0.1/cb"));
        assert!(!is_loopback_redirect("http://evil.example/cb"));
        assert!(!is_loopback_redirect("http://127.0.0.1.evil.example/cb"));
        assert!(!is_loopback_redirect("http://127.0.0.1@evil.example/cb"));
        assert!(!is_loopback_redirect("myapp://cb"));
    }

    #[test]
    fn codes_from_links() {
        assert_eq!(extract_code("https://collab.example.com/join#gci1.ws_x.y"), "gci1.ws_x.y");
        assert_eq!(extract_code(" gci1.ws_x.y "), "gci1.ws_x.y");
    }

    fn join_values(return_to: &str) -> JoinPageValues<'_> {
        JoinPageValues {
            api: "https://collab.example.com",
            page: "https://collab.example.com/join",
            return_to,
            script: "https://collab.example.com/join.js",
            server_url: "https://collab.example.com",
        }
    }

    /// Links to the privacy policy and the terms, in English and Indonesian, on the hosted
    /// server's invite page, opened without a referrer.
    #[test]
    fn the_hosted_invite_page_links_the_privacy_policy_and_the_terms() {
        let html = join_page_html(Mode::Hosted, &join_values(""));
        for (href, text) in [
            ("https://graphrt.com/privacy/", "Privacy policy"),
            ("https://graphrt.com/terms/", "Terms"),
            ("https://graphrt.com/id/privacy/", "Kebijakan privasi"),
            ("https://graphrt.com/id/terms/", "Ketentuan"),
        ] {
            let link = format!("<a href=\"{href}\" target=\"_blank\" rel=\"noopener noreferrer\">{text}</a>");
            assert_eq!(html.matches(&link).count(), 1, "{link} in {html}");
        }
        assert_eq!(html.matches("<a ").count(), 4, "{html}");
        assert!(html.contains("<p lang=\"id\"><a href=\"https://graphrt.com/id/"), "{html}");
        // Below the actions, at the end of the card, and styled.
        let actions = html.find("<div id=\"actions\">").unwrap();
        let legal = html.find("<footer class=\"legal\">").unwrap();
        assert!(actions < legal && html.contains("</details>\n<footer class=\"legal\">"), "{html}");
        assert!(html.contains("</footer>\n</main>"), "{html}");
        assert!(html.contains(".legal{"), "{html}");
        assert!(!html.contains("{legal}") && !html.contains("{style}"), "{html}");
    }

    /// A self hosted server's invite page is the page without the placeholder, and names
    /// nothing of graphrt.com.
    #[test]
    fn the_self_hosted_invite_page_has_no_legal_links() {
        let values = join_values("https://studio.example.com/");
        let html = join_page_html(Mode::SelfHosted, &values);
        let expected = JOIN_PAGE
            .replace("</details>{legal}\n", "</details>\n")
            .replace("{style}", JOIN_STYLE)
            .replace("{logo}", JOIN_LOGO)
            .replace("{api}", values.api)
            .replace("{page}", values.page)
            .replace("{return_to}", values.return_to)
            .replace("{script}", values.script)
            .replace("{server_url}", values.server_url);
        assert_eq!(html, expected);
        assert!(!html.contains("graphrt.com") && !html.contains("legal"), "{html}");
        assert!(html.contains("</details>\n</main>"), "{html}");
    }

    /// A value from the config or the request that holds the placeholder stays text: it adds
    /// no links on a self hosted server, and no second set on the hosted one.
    #[test]
    fn the_legal_placeholder_in_a_value_stays_text() {
        let tricky = "https://studio.example.com/?a={legal}&b=\"<x>\"";
        let escaped = "https://studio.example.com/?a={legal}&amp;b=&quot;&lt;x&gt;&quot;";
        let own = join_page_html(Mode::SelfHosted, &join_values(tricky));
        assert!(own.contains(&format!("data-return-to=\"{escaped}\"")), "{own}");
        assert!(!own.contains("graphrt.com") && !own.contains("<footer"), "{own}");
        let hosted = join_page_html(Mode::Hosted, &join_values(tricky));
        assert!(hosted.contains(&format!("data-return-to=\"{escaped}\"")), "{hosted}");
        assert_eq!(hosted.matches("<footer class=\"legal\">").count(), 1, "{hosted}");
        assert_eq!(hosted.matches("https://graphrt.com/").count(), 4, "{hosted}");
    }

    #[test]
    fn sync_tokens_from_headers() {
        let mut headers = HeaderMap::new();
        headers
            .insert(header::SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static("graphrt-collab.v1, bearer.gca1.abc.def"));
        assert_eq!(sync_token(&headers).as_deref(), Some("gca1.abc.def"));
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer t2"));
        assert_eq!(sync_token(&headers).as_deref(), Some("t2"));
    }

    /// Deleting a workspace or a project while someone has a project open: its folder must stay
    /// gone. The session is a connection in the room, as `sync::run` makes it.
    mod delete_with_an_open_session {
        use std::collections::BTreeMap;
        use std::time::Duration;

        use tokio::sync::mpsc;
        use tower::ServiceExt as _;

        use super::super::super::room::{Outgoing, PEER_QUEUE, Room};
        use super::super::super::{CollabConfig, Options, ServiceKeys};
        use super::*;
        use crate::ProjectDoc;
        use crate::protocol::Person;

        /// Longer than a room stays open once empty.
        const PAST_IDLE: Duration = Duration::from_secs(31);

        struct Setup {
            dir: std::path::PathBuf,
            server: Arc<Server>,
            owner: Account,
            token: String,
            ws: String,
            project: String,
        }

        fn setup(name: &str) -> Setup {
            let dir =
                graphrt_core::private_fs::create_fresh_temp_dir(&format!("graphrt-collab-delete-{name}")).unwrap();
            let yaml = format!("public_url: http://127.0.0.1:8790\ndata_dir: {}\n", dir.display());
            let config: CollabConfig = graphrt_core::yaml::from_str(&yaml, true).unwrap();
            let options = Options {
                config,
                signing_key: Some("ab".repeat(32)),
                secrets_key: None,
                client_ids: BTreeMap::new(),
                client_secrets: BTreeMap::new(),
                verifiers: None,
            };
            let server = Server::open_with_keys(options, &ServiceKeys::default()).unwrap();
            let owner = server
                .accounts
                .upsert(NewIdentity {
                    kind: AccountKind::Oidc,
                    subject: "owner".into(),
                    email: None,
                    name: "Owner".into(),
                    groups: Vec::new(),
                })
                .unwrap();
            let ws = server.workspaces.create("Team", &owner.id).unwrap().id;
            let project = server.workspaces.add_project(&ws, "Bot", &owner.id, 10).unwrap();
            let now = now_ms() / 1000;
            let claims = AccessClaims { sub: owner.id.clone(), ws: Some(ws.clone()), iat: now, exp: now + 3600 };
            let token = server.signing.sign(&claims).unwrap();
            Setup { dir, server, owner, token, ws, project }
        }

        impl Setup {
            fn workspace_dir(&self) -> std::path::PathBuf {
                self.dir.join("workspaces").join(&self.ws)
            }

            fn project_dir(&self) -> std::path::PathBuf {
                self.workspace_dir().join("projects").join(&self.project)
            }

            /// Open the project and join it as a session that edits.
            fn open_session(&self) -> (Arc<Room>, mpsc::Receiver<Outgoing>, ProjectDoc) {
                let room = self.server.rooms.get_or_open(&self.ws, &self.project, self.project_dir()).unwrap();
                let (tx, rx) = mpsc::channel(PEER_QUEUE);
                let person = Person {
                    id: self.owner.id.clone(),
                    name: "Owner".into(),
                    role: "owner".into(),
                    color: "#000".into(),
                };
                room.join(1, person, &self.owner.id, Role::Owner, tx);
                let doc = ProjectDoc::new();
                let update = doc.apply_json(json!({"name": "Before"}).as_object().unwrap()).unwrap().unwrap();
                room.apply(Some(1), "Owner", &update).unwrap();
                (room, rx, doc)
            }

            async fn delete(&self, path: &str) -> StatusCode {
                let request = axum::http::Request::builder()
                    .method("DELETE")
                    .uri(path)
                    .header(header::AUTHORIZATION, format!("Bearer {}", self.token))
                    .body(axum::body::Body::empty())
                    .unwrap();
                router(&self.server).oneshot(request).await.unwrap().status()
            }
        }

        /// What the session does after the delete: it has not read its close yet and sends one
        /// more edit and a version, then it ends and the room closes when idle.
        async fn keep_editing_then_leave(
            setup: &Setup,
            room: &Arc<Room>,
            rx: &mut mpsc::Receiver<Outgoing>,
            doc: &ProjectDoc,
        ) {
            let told = std::iter::from_fn(|| rx.try_recv().ok()).any(|m| matches!(m, Outgoing::Close(_)));
            assert!(told, "the session is told to leave");
            let update = doc.apply_json(json!({"name": "After"}).as_object().unwrap()).unwrap().unwrap();
            // Refused once the project is deleted (`room.rs` tests what each answers); the folder
            // is what is checked here.
            let _edit = room.apply(Some(1), "Owner", &update);
            let _version = room.save_version("by hand", "Owner");
            if room.leave(1) {
                setup.server.rooms.close_when_idle(room);
            }
        }

        #[tokio::test(start_paused = true)]
        async fn a_deleted_project_stays_gone() {
            let setup = setup("project");
            let (room, mut rx, doc) = setup.open_session();
            let path = format!("/v1/workspaces/{}/projects/{}", setup.ws, setup.project);
            assert_eq!(setup.delete(&path).await, StatusCode::OK);
            assert!(!setup.project_dir().exists());
            keep_editing_then_leave(&setup, &room, &mut rx, &doc).await;
            tokio::time::sleep(PAST_IDLE).await;
            assert!(!setup.project_dir().exists(), "the deleted project was written again");
            assert!(setup.workspace_dir().join("workspace.json").exists(), "the workspace stays");
            let _ = std::fs::remove_dir_all(&setup.dir);
        }

        #[tokio::test(start_paused = true)]
        async fn a_deleted_workspace_stays_gone() {
            let setup = setup("workspace");
            let (room, mut rx, doc) = setup.open_session();
            assert_eq!(setup.delete(&format!("/v1/workspaces/{}", setup.ws)).await, StatusCode::OK);
            assert!(!setup.workspace_dir().exists());
            keep_editing_then_leave(&setup, &room, &mut rx, &doc).await;
            tokio::time::sleep(PAST_IDLE).await;
            assert!(!setup.workspace_dir().exists(), "the deleted workspace's project was written again");
            let _ = std::fs::remove_dir_all(&setup.dir);
        }

        /// The server stops inside the 30 seconds (an app that mounts the router keeps its runtime).
        #[tokio::test(start_paused = true)]
        async fn a_deleted_workspace_stays_gone_when_the_server_stops() {
            let setup = setup("stop");
            let (room, mut rx, doc) = setup.open_session();
            assert_eq!(setup.delete(&format!("/v1/workspaces/{}", setup.ws)).await, StatusCode::OK);
            keep_editing_then_leave(&setup, &room, &mut rx, &doc).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
            setup.server.shutdown();
            tokio::time::sleep(PAST_IDLE).await;
            assert!(!setup.workspace_dir().exists(), "the deleted workspace's project was written again");
            let _ = std::fs::remove_dir_all(&setup.dir);
        }
    }

    #[test]
    fn escapes_html_and_forms() {
        assert_eq!(html_escape("<a href=\"x\">&"), "&lt;a href=&quot;x&quot;&gt;&amp;");
        assert_eq!(form_encode("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
    }
}
