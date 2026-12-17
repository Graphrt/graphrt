//! The operator's admin API (preview): off unless a client is configured, signed requests only,
//! read only lists of every account and workspace, and an audit entry for every call.

#![cfg(feature = "server")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use graphrt_collab::server::admin::{MAX_SKEW_SECS, Signed, sign};
use graphrt_collab::server::http::router;
use graphrt_collab::server::{CollabConfig, Options, Server};
use graphrt_console::Role;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const KEY: &str = "an-admin-key-of-at-least-32-characters-0001";
const ACTOR: &str = "ops@operator.example";

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

struct World {
    app: Router,
    server: Arc<Server>,
    dir: PathBuf,
    /// The address signed requests come from (the last `X-Forwarded-For` entry).
    address: String,
}

fn open(extra_yaml: &str, keys: &[(&str, &str)]) -> Result<World, graphrt_collab::server::ServerError> {
    let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-collab-admin").expect("temp dir");
    let yaml = format!(
        "public_url: http://127.0.0.1:8790\nbehind_proxy: true\ndata_dir: {}\nlimits: {{ requests_per_minute: 6000 }}\n{extra_yaml}",
        dir.display()
    );
    let config: CollabConfig = graphrt_core::yaml::from_str(&yaml, true).unwrap();
    let admin_keys: BTreeMap<String, String> =
        keys.iter().map(|(id, key)| ((*id).to_owned(), (*key).to_owned())).collect();
    let options = Options {
        config,
        signing_key: None,
        secrets_key: None,
        client_ids: Default::default(),
        client_secrets: Default::default(),
        verifiers: None,
    };
    let server = Server::open_with_admin_keys(options, &admin_keys)?;
    Ok(World { app: router(&server), server, dir, address: "203.0.113.7".into() })
}

/// What a test does to a correctly signed request before it is sent.
type Change = Box<dyn FnOnce(&mut Signed)>;

const ADMIN: &str = "admin:\n  clients:\n    - { id: hq, key_env: COLLAB_ADMIN_HQ_KEY }\n";

fn world() -> World {
    open(ADMIN, &[("hq", KEY)]).unwrap()
}

impl World {
    async fn send(&self, request: Request<Body>) -> (StatusCode, Value) {
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// A correctly signed GET, changed by `change` before it is sent.
    async fn get_with(&self, path: &str, change: impl FnOnce(&mut Signed)) -> (StatusCode, Value) {
        let mut signed = Signed {
            client: "hq".into(),
            timestamp: now().to_string(),
            actor: ACTOR.into(),
            request_id: "req-1".into(),
            reason: String::new(),
            signature: String::new(),
        };
        signed.signature = sign(KEY, &signed, "GET", path, b"");
        change(&mut signed);
        let request = Request::builder()
            .method(Method::GET)
            .uri(path)
            .header("x-forwarded-for", &self.address)
            .header("x-admin-client", &signed.client)
            .header("x-admin-timestamp", &signed.timestamp)
            .header("x-admin-actor", &signed.actor)
            .header("x-admin-request-id", &signed.request_id)
            .header("x-admin-reason", &signed.reason)
            .header("x-admin-signature", &signed.signature)
            .body(Body::empty())
            .unwrap();
        self.send(request).await
    }

    async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.get_with(path, |_| {}).await
    }

    /// A workspace `name` whose owner `person` joined with an invite. Returns the workspace id.
    async fn team(&self, name: &str, person: &str) -> String {
        let (workspace, code) = self.server.bootstrap_invite(name, Role::Owner, None, 24).unwrap();
        let request = Request::builder()
            .method(Method::POST)
            .uri("/v1/invites/redeem")
            .header("content-type", "application/json")
            .header("x-forwarded-for", "203.0.113.9")
            .body(Body::from(json!({ "code": code, "name": person }).to_string()))
            .unwrap();
        let (status, body) = self.send(request).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        workspace
    }

    /// Everything the server's audit log holds, as text.
    fn audit_text(&self) -> String {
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
        read(&self.dir.join("audit"), &mut out);
        out
    }
}

#[tokio::test]
async fn without_an_admin_client_the_api_does_not_exist() {
    let world = open("", &[]).unwrap();
    for path in
        ["/v1/admin/stats", "/v1/admin/accounts", "/v1/admin/workspaces", "/v1/admin/workspaces/ws_0123456789abcdef"]
    {
        // Even a request signed with a key the caller made up: the route is simply not there.
        let (status, body) = world.get(path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(body["error"]["message"], "no such route", "the same answer as any unknown route");
    }
    let (status, unknown) = world.get("/v1/no-such-thing").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(unknown["error"]["message"], "no such route");
}

#[tokio::test]
async fn a_listed_client_without_its_key_stops_the_server_from_starting() {
    assert!(open(ADMIN, &[]).is_err(), "the key variable is not set");
    assert!(open(ADMIN, &[("hq", "   ")]).is_err(), "an empty key");
    assert!(open(ADMIN, &[("hq", "short")]).is_err(), "a key under 32 characters");
    assert!(open(ADMIN, &[("other", KEY)]).is_err(), "a key for another client");
    assert!(open(ADMIN, &[("hq", KEY)]).is_ok());
}

#[tokio::test]
async fn the_plain_open_refuses_a_config_with_admin_clients() {
    // `Server::open` knows no admin keys: a config that asks for the admin API cannot start
    // through it and come up without the API.
    let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-collab-admin").expect("temp dir");
    let yaml = format!("public_url: http://127.0.0.1:8790\ndata_dir: {}\n{ADMIN}", dir.display());
    let config: CollabConfig = graphrt_core::yaml::from_str(&yaml, true).unwrap();
    let opened = Server::open(Options {
        config,
        signing_key: None,
        secrets_key: None,
        client_ids: Default::default(),
        client_secrets: Default::default(),
        verifiers: None,
    });
    assert!(opened.is_err());
}

#[tokio::test]
async fn unsigned_and_badly_signed_requests_are_refused() {
    let world = world();
    world.team("Toko Rasa", "Rina").await;

    // No headers at all, and a member's ordinary access token: neither is an admin request.
    let bare = Request::get("/v1/admin/accounts").header("x-forwarded-for", "203.0.113.7").body(Body::empty()).unwrap();
    assert_eq!(world.send(bare).await.0, StatusCode::BAD_REQUEST);
    let (token, _) = {
        let account = world.server.config().data_dir.join("accounts");
        let id = std::fs::read_dir(account)
            .unwrap()
            .flatten()
            .next()
            .unwrap()
            .path()
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let request = Request::get("/v1/admin/accounts")
            .header("x-forwarded-for", "203.0.113.7")
            .header("authorization", format!("Bearer not-an-admin-credential-{id}"))
            .body(Body::empty())
            .unwrap();
        (world.send(request).await, id)
    };
    assert_eq!(token.0, StatusCode::BAD_REQUEST, "a bearer token is not a signature");

    let path = "/v1/admin/accounts";
    let stale = (now() - MAX_SKEW_SECS - 60).to_string();
    let ahead = (now() + MAX_SKEW_SECS + 60).to_string();
    let cases: Vec<(&str, Change)> = vec![
        (
            "another key",
            Box::new(|s| s.signature = sign("some-other-key-some-other-key-some-other", s, "GET", path, b"")),
        ),
        (
            "an unknown client",
            Box::new(|s| {
                s.client = "nobody".into();
                s.signature = sign(KEY, s, "GET", path, b"");
            }),
        ),
        (
            "a stale timestamp, correctly signed",
            Box::new(move |s| {
                s.timestamp = stale;
                s.signature = sign(KEY, s, "GET", path, b"");
            }),
        ),
        (
            "a timestamp from the future, correctly signed",
            Box::new(move |s| {
                s.timestamp = ahead;
                s.signature = sign(KEY, s, "GET", path, b"");
            }),
        ),
        ("the actor changed after signing", Box::new(|s| s.actor = "someone-else@operator.example".into())),
        ("the request id changed after signing", Box::new(|s| s.request_id = "req-2".into())),
        ("a reason added after signing", Box::new(|s| s.reason = "added later".into())),
        ("signed for another path", Box::new(|s| s.signature = sign(KEY, s, "GET", "/v1/admin/workspaces", b""))),
        ("signed for another method", Box::new(|s| s.signature = sign(KEY, s, "DELETE", path, b""))),
    ];
    let mut world = world;
    for (at, (name, change)) in cases.into_iter().enumerate() {
        // One address per case, so the limit of failures per address is not what answers.
        world.address = format!("198.51.100.{at}");
        let (status, body) = world.get_with(path, change).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{name}: {body}");
        assert!(body.to_string().find("Rina").is_none(), "{name}: a refusal shows nothing");
    }
    // A query the signature does not cover.
    let (status, _) =
        world.get_with("/v1/admin/accounts?limit=200", |s| s.signature = sign(KEY, s, "GET", path, b"")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let audit = world.audit_text();
    assert!(audit.contains("\"admin.auth\"") && audit.contains("\"denied\""), "refusals are in the audit log");
    assert!(!audit.contains("admin.accounts.list"), "nothing was listed");
}

#[tokio::test]
async fn accounts_and_workspaces_are_listed_in_pages() {
    let world = world();
    let first = world.team("Toko Rasa", "Rina").await;
    world.team("Kopi Nusantara", "Budi").await;
    world.team("Arunika", "Sari").await;

    let (status, stats) = world.get("/v1/admin/stats").await;
    assert_eq!(status, StatusCode::OK, "{stats}");
    assert_eq!(
        (stats["accounts"].as_u64(), stats["workspaces"].as_u64(), stats["members"].as_u64()),
        (Some(3), Some(3), Some(3))
    );
    assert_eq!(stats["accounts_new_7d"], 3);
    assert_eq!(stats["accounts_disabled"], 0);
    assert!(stats["version"].is_string() && stats["as_of_ms"].is_u64());

    // Pages of two: three accounts come as two pages, in id order, none twice.
    let (_, page) = world.get("/v1/admin/accounts?limit=2").await;
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let cursor = page["next_cursor"].as_str().expect("a second page");
    assert_eq!(cursor, items[1]["id"]);
    let (_, rest) = world.get(&format!("/v1/admin/accounts?limit=2&cursor={cursor}")).await;
    assert_eq!(rest["items"].as_array().unwrap().len(), 1);
    assert!(rest["next_cursor"].is_null());
    let mut ids: Vec<&str> =
        items.iter().chain(rest["items"].as_array().unwrap()).map(|a| a["id"].as_str().unwrap()).collect();
    let sorted = {
        let mut copy = ids.clone();
        copy.sort_unstable();
        copy
    };
    assert_eq!(ids, sorted);
    ids.dedup();
    assert_eq!(ids.len(), 3);
    let account = &items[0];
    assert_eq!(account["workspaces"], 1);
    assert_eq!(account["disabled"], false);
    assert_eq!(account["kind"], "invite");
    assert!(account["created_ms"].is_u64());

    let (_, workspaces) = world.get("/v1/admin/workspaces").await;
    let listed = workspaces["items"].as_array().unwrap();
    assert_eq!(listed.len(), 3);
    assert!(workspaces["next_cursor"].is_null());
    let toko = listed.iter().find(|w| w["id"] == first.as_str()).unwrap();
    assert_eq!((toko["name"].as_str(), toko["members"].as_u64()), (Some("Toko Rasa"), Some(1)));
    assert_eq!(toko["owners"][0]["name"], "Rina");
    assert!(toko.get("member_list").is_none(), "the list holds counts, the detail holds members");

    let (status, detail) = world.get(&format!("/v1/admin/workspaces/{first}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["member_list"][0]["role"], "owner");
    assert_eq!(detail["member_list"][0]["name"], "Rina");

    for missing in ["/v1/admin/workspaces/ws_0000000000000000", "/v1/admin/workspaces/not-an-id"] {
        assert_eq!(world.get(missing).await.0, StatusCode::NOT_FOUND, "{missing}");
    }
    // The limit is bounded, whatever is asked.
    assert_eq!(world.get("/v1/admin/accounts?limit=100000").await.0, StatusCode::OK);
    assert_eq!(world.get("/v1/admin/accounts?limit=abc").await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn answers_hold_no_token_no_key_and_no_refresh_record() {
    let world = world();
    let workspace = world.team("Toko Rasa", "Rina").await;
    for path in [
        "/v1/admin/stats".to_owned(),
        "/v1/admin/accounts".to_owned(),
        "/v1/admin/workspaces".to_owned(),
        format!("/v1/admin/workspaces/{workspace}"),
    ] {
        let (status, body) = world.get(&path).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        let text = body.to_string();
        for secret in ["refresh", "hash", "token", "secret", "subject", "groups", "invites", KEY] {
            assert!(!text.contains(secret), "{path} shows `{secret}`: {text}");
        }
    }
}

#[tokio::test]
async fn every_call_is_in_the_audit_log_with_the_person_it_was_made_for() {
    let world = world();
    let workspace = world.team("Toko Rasa", "Rina").await;
    world
        .get_with("/v1/admin/accounts", |s| {
            s.reason = "weekly%20review".into();
            s.request_id = "req-accounts".into();
            s.signature = sign(KEY, s, "GET", "/v1/admin/accounts", b"");
        })
        .await;
    world.get("/v1/admin/stats").await;
    world.get("/v1/admin/workspaces").await;
    world.get(&format!("/v1/admin/workspaces/{workspace}")).await;

    let audit = world.audit_text();
    for action in ["admin.stats", "admin.accounts.list", "admin.workspaces.list", "admin.workspaces.get"] {
        assert!(audit.contains(&format!("\"{action}\"")), "{action} is not in the audit log");
    }
    let line = audit.lines().find(|line| line.contains("admin.accounts.list")).unwrap();
    assert!(line.contains("\"kind\":\"admin\"") && line.contains("\"id\":\"hq\""), "{line}");
    assert!(line.contains(ACTOR), "the person the client acted for: {line}");
    assert!(line.contains("req-accounts") && line.contains("weekly review"), "{line}");
    assert!(!audit.contains(KEY));
}

#[tokio::test]
async fn the_admin_api_only_reads() {
    let world = world();
    let workspace = world.team("Toko Rasa", "Rina").await;
    for (method, path) in [
        (Method::POST, "/v1/admin/accounts".to_owned()),
        (Method::DELETE, format!("/v1/admin/workspaces/{workspace}")),
        (Method::PUT, format!("/v1/admin/workspaces/{workspace}")),
        (Method::PATCH, "/v1/admin/stats".to_owned()),
    ] {
        let request = Request::builder()
            .method(method.clone())
            .uri(&path)
            .header("x-forwarded-for", "203.0.113.7")
            .body(Body::empty())
            .unwrap();
        let (status, _) = world.send(request).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
    }
    assert_eq!(world.get(&format!("/v1/admin/workspaces/{workspace}")).await.0, StatusCode::OK, "still there");
}

#[tokio::test]
async fn a_client_that_signs_correctly_is_never_slowed_down_by_the_failure_limit() {
    let world = world();
    for _ in 0..80 {
        assert_eq!(world.get("/v1/admin/stats").await.0, StatusCode::OK);
    }
}

#[tokio::test]
async fn repeated_bad_signatures_from_one_address_are_slowed_down() {
    let world = world();
    let mut limited = false;
    for _ in 0..40 {
        let (status, _) = world.get_with("/v1/admin/stats", |s| s.signature = "0".repeat(64)).await;
        if status == StatusCode::TOO_MANY_REQUESTS {
            limited = true;
            break;
        }
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    assert!(limited, "the limit of failed sign ins applies");
}
