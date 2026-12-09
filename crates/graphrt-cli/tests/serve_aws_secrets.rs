//! `graphrt serve` with several named API keys (`GRAPHRT_API_KEYS`) and with
//! secrets kept in AWS Secrets Manager (`GRAPHRT_SECRET_REFS`), as a direct
//! Lambda deployment starts it: the real binary, and a fake Secrets Manager.
#![cfg(all(feature = "named-api-keys", feature = "secret-refs", unix))]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use graphrt_util::api_keys::ApiKeyRing;

const FOUND: &str = "arn:aws:secretsmanager:ap-southeast-1:123456789012:secret:found-AbCdEf";
const MISSING: &str = "arn:aws:secretsmanager:ap-southeast-1:123456789012:secret:missing-AbCdEf";
const DENIED: &str = "arn:aws:secretsmanager:ap-southeast-1:123456789012:secret:denied-AbCdEf";

fn hello() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/hello.yaml").display().to_string()
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// One request to the server: the status line's code.
fn status(port: u16, path: &str, bearer: Option<&str>) -> u16 {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let auth = bearer.map(|key| format!("Authorization: Bearer {key}\r\n")).unwrap_or_default();
    write!(stream, "GET {path} HTTP/1.1\r\nHost: x\r\n{auth}Connection: close\r\n\r\n").unwrap();
    let mut text = String::new();
    let _ = stream.read_to_string(&mut text);
    text.split_whitespace().nth(1).and_then(|code| code.parse().ok()).unwrap_or(0)
}

struct Server {
    child: Child,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn(env: &[(&str, &str)]) -> (Child, u16) {
    let port = free_port();
    let child = Command::new(env!("CARGO_BIN_EXE_graphrt"))
        .args(["serve", &hello(), "--addr", &format!("127.0.0.1:{port}")])
        .env_remove("GRAPHRT_API_KEY")
        .env_remove("GRAPHRT_API_KEYS")
        .env_remove("GRAPHRT_SIGNING_KEY")
        .env_remove("GRAPHRT_SECRET_REFS")
        .env("AWS_ACCESS_KEY_ID", "AKIAFAKEFAKEFAKE")
        .env("AWS_SECRET_ACCESS_KEY", "fake-secret-key-value")
        .env("AWS_REGION", "ap-southeast-1")
        .envs(env.iter().copied())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start graphrt serve");
    (child, port)
}

fn start(env: &[(&str, &str)]) -> Server {
    let (mut child, port) = spawn(env);
    let started = Instant::now();
    loop {
        if let Some(exit) = child.try_wait().unwrap() {
            let mut stderr = String::new();
            child.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
            panic!("the server stopped ({exit}): {stderr}");
        }
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() && status(port, "/healthz", None) == 200 {
            return Server { child, port };
        }
        assert!(started.elapsed() < Duration::from_secs(30), "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The server's stderr after it stopped on its own.
fn stops_with(env: &[(&str, &str)]) -> String {
    let (mut child, _) = spawn(env);
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        assert!(started.elapsed() < Duration::from_secs(30), "the server kept running");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut stderr = String::new();
    child.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
    assert_ne!(child.wait().unwrap().code(), Some(0));
    stderr
}

fn ring() -> String {
    let mut ring = ApiKeyRing::default();
    ring.insert("web", "grk_web_key").unwrap();
    ring.insert("ci", "grk_ci_key").unwrap();
    ring.encode()
}

#[test]
fn every_named_key_is_admitted_and_a_revoked_or_unknown_one_is_not() {
    let text = ring();
    let server = start(&[("GRAPHRT_API_KEYS", &text), ("GRAPHRT_SIGNING_KEY", "signing-secret-value")]);
    assert_eq!(status(server.port, "/v1/workflows", None), 401);
    assert_eq!(status(server.port, "/v1/workflows", Some("grk_web_key")), 200);
    assert_eq!(status(server.port, "/v1/workflows", Some("grk_ci_key")), 200);
    assert_eq!(status(server.port, "/v1/workflows", Some("grk_revoked")), 401);
    assert_eq!(status(server.port, "/v1/workflows", Some("signing-secret-value")), 401, "the signing key is no key");
    assert_eq!(status(server.port, "/healthz", None), 200);
}

#[test]
fn an_older_plain_key_keeps_working_next_to_named_keys() {
    let text = ring();
    let server = start(&[("GRAPHRT_API_KEY", "grk_old_plain"), ("GRAPHRT_API_KEYS", &text)]);
    assert_eq!(status(server.port, "/v1/workflows", Some("grk_old_plain")), 200);
    assert_eq!(status(server.port, "/v1/workflows", Some("grk_ci_key")), 200);
    assert_eq!(status(server.port, "/v1/workflows", Some("nope")), 401);
}

#[test]
fn named_keys_without_a_signing_key_do_not_start() {
    let text = ring();
    let stderr = stops_with(&[("GRAPHRT_API_KEYS", &text)]);
    assert!(stderr.contains("GRAPHRT_SIGNING_KEY"), "{stderr}");
}

#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<(String, String, String)>>>);

async fn secrets_manager(State(calls): State<Calls>, headers: HeaderMap, body: Bytes) -> impl IntoResponse {
    let target = headers.get("x-amz-target").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let id = body["SecretId"].as_str().unwrap_or_default().to_owned();
    calls.0.lock().unwrap().push((target, auth, id.clone()));
    let (code, json) = match id.as_str() {
        FOUND => (StatusCode::OK, r#"{"SecretString":"{\"api_key\":\"grk_from_secrets_manager\"}"}"#),
        MISSING => (
            StatusCode::BAD_REQUEST,
            r#"{"__type":"ResourceNotFoundException","message":"Secrets Manager can't find the specified secret."}"#,
        ),
        _ => (
            StatusCode::BAD_REQUEST,
            r#"{"__type":"AccessDeniedException","message":"User: arn:aws:sts::1:assumed-role/x is not authorized"}"#,
        ),
    };
    (code, [("content-type", "application/x-amz-json-1.1")], json)
}

async fn fake_secrets_manager() -> (String, Calls) {
    let calls = Calls::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().route("/", post(secrets_manager)).with_state(calls.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, calls)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_is_read_from_secrets_manager_when_the_server_starts() {
    let (endpoint, calls) = fake_secrets_manager().await;
    let refs = format!("GRAPHRT_API_KEY={FOUND}#api_key");
    let port_and_status = tokio::task::spawn_blocking(move || {
        let server = start(&[("GRAPHRT_SECRET_REFS", &refs), ("GRAPHRT_AWS_ENDPOINT_URL", &endpoint)]);
        (
            status(server.port, "/v1/workflows", Some("grk_from_secrets_manager")),
            status(server.port, "/v1/workflows", Some(FOUND)),
            status(server.port, "/v1/workflows", None),
        )
    })
    .await
    .unwrap();
    assert_eq!(port_and_status, (200, 401, 401), "the value of the secret is the API key");
    let calls = calls.0.lock().unwrap();
    assert_eq!(calls.len(), 1, "one call for the one secret: {calls:?}");
    assert_eq!(calls[0].0, "secretsmanager.GetSecretValue");
    assert_eq!(calls[0].2, FOUND);
    assert!(calls[0].1.contains("/ap-southeast-1/secretsmanager/aws4_request"), "{}", calls[0].1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_that_cannot_be_read_stops_the_server_with_a_clear_message() {
    let (endpoint, _calls) = fake_secrets_manager().await;
    let (missing, denied) = tokio::task::spawn_blocking(move || {
        let missing = stops_with(&[
            ("GRAPHRT_SECRET_REFS", &format!("OPENAI_API_KEY={MISSING}")),
            ("GRAPHRT_AWS_ENDPOINT_URL", &endpoint),
        ]);
        let denied = stops_with(&[
            ("GRAPHRT_SECRET_REFS", &format!("OPENAI_API_KEY={DENIED}")),
            ("GRAPHRT_AWS_ENDPOINT_URL", &endpoint),
        ]);
        (missing, denied)
    })
    .await
    .unwrap();
    assert!(missing.contains("secret OPENAI_API_KEY (arn:aws:secretsmanager:"), "{missing}");
    assert!(missing.contains("check the ARN"), "{missing}");
    assert!(denied.contains("secretsmanager:GetSecretValue"), "{denied}");
    assert!(!denied.contains("assumed-role"), "AWS's own text is not echoed: {denied}");
}
