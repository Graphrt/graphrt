//! Providers a host builds from its environment, against fake servers.
//!
//! Azure OpenAI: the v1 path, the key in the `api-key` header (never `Authorization`), the
//! deployment as the model, no `api-version` unless `AZURE_OPENAI_API_VERSION` asks for one, and
//! Azure's errors mapped to typed errors. DeepSeek: `DEEPSEEK_API_KEY` as a bearer token on the
//! OpenAI-compatible path, `max_tokens`, and `DEEPSEEK_BASE_URL` for another endpoint.

#![cfg(feature = "openai")]
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::sync::{Arc, Mutex};

use graphrt_llm::{ChatRequest, LlmError, Message, ModelRegistry, collect};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const KEY: &str = "azure-test-key-0123456789";

/// A request seen by the test server.
#[derive(Clone, Debug)]
struct Seen {
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

type Handler = Arc<dyn Fn(&Seen) -> (u16, &'static str, String) + Send + Sync>;

/// Serve requests with `handler` until the test ends. Returns the base URL and the log.
async fn serve(handler: Handler) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let log2 = log.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { break };
            let handler = handler.clone();
            let log = log2.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let header_end = loop {
                    let n = socket.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let mut lines = head.split("\r\n");
                let request_line = lines.next().unwrap_or_default();
                let path = request_line.split(' ').nth(1).unwrap_or_default().to_owned();
                let headers: Vec<(String, String)> = lines
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
                    .collect();
                let len: usize =
                    headers.iter().find(|(k, _)| k == "content-length").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
                while buf.len() < header_end + len {
                    let n = socket.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                let body = String::from_utf8_lossy(&buf[header_end..]).to_string();
                let seen = Seen { path, headers, body };
                let (status, content_type, response) = handler(&seen);
                log.lock().unwrap().push(seen);
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{response}",
                    response.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (format!("http://{addr}"), log)
}

fn azure_ok() -> (u16, &'static str, String) {
    let body = concat!(
        "data: {\"choices\":[],\"prompt_filter_results\":[]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hello\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    (200, "text/event-stream", body.to_owned())
}

fn vars(endpoint: &str, version: Option<&str>) -> Vec<(String, String)> {
    let mut vars = vec![
        ("AZURE_OPENAI_ENDPOINT".to_owned(), format!("{endpoint}/")),
        ("AZURE_OPENAI_API_KEY".to_owned(), format!("{KEY}\n")),
    ];
    if let Some(version) = version {
        vars.push(("AZURE_OPENAI_API_VERSION".to_owned(), version.to_owned()));
    }
    vars
}

#[tokio::test]
async fn azure_from_env_calls_the_v1_api_with_the_api_key_header() {
    let (endpoint, log) = serve(Arc::new(|_| azure_ok())).await;
    let registry = ModelRegistry::from_vars(&vars(&endpoint, None)).unwrap();
    let model = registry.get("azure-openai").unwrap();
    for deployment in ["gpt-4o-prod", "o4-mini-eu"] {
        let request = ChatRequest::new(deployment, vec![Message::user("hi")]).with_max_tokens(7);
        let response = collect(model.chat(request).await.unwrap(), |_| {}).await.unwrap();
        assert_eq!(response.text, "hello");
    }
    let seen = log.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    for (request, deployment) in seen.iter().zip(["gpt-4o-prod", "o4-mini-eu"]) {
        assert_eq!(request.path, "/openai/v1/chat/completions", "the v1 API takes no api-version");
        assert_eq!(request.header("api-key"), Some(KEY));
        assert_eq!(request.header("authorization"), None);
        let body: serde_json::Value = serde_json::from_str(&request.body).unwrap();
        assert_eq!(body["model"], deployment);
        assert_eq!(body["max_completion_tokens"], 7);
    }
}

#[tokio::test]
async fn azure_api_version_goes_in_the_query() {
    let (endpoint, log) = serve(Arc::new(|_| azure_ok())).await;
    let registry = ModelRegistry::from_vars(&vars(&endpoint, Some("preview"))).unwrap();
    let request = ChatRequest::new("gpt-4o-prod", vec![Message::user("hi")]);
    collect(registry.get("azure-openai").unwrap().chat(request).await.unwrap(), |_| {}).await.unwrap();
    let seen = log.lock().unwrap().clone();
    assert_eq!(seen[0].path, "/openai/v1/chat/completions?api-version=preview");
    assert_eq!(seen[0].header("api-key"), Some(KEY));
}

#[tokio::test]
async fn azure_errors_are_typed_and_never_carry_the_key() {
    let (endpoint, _log) = serve(Arc::new(|seen: &Seen| {
        let body: serde_json::Value = serde_json::from_str(&seen.body).unwrap_or_default();
        match body["model"].as_str() {
            Some("missing") => (
                404,
                "application/json",
                r#"{"error":{"code":"DeploymentNotFound","message":"The API deployment for this resource does not exist."}}"#
                    .to_owned(),
            ),
            _ => (
                401,
                "application/json",
                r#"{"error":{"code":"401","message":"Access denied due to invalid subscription key or wrong API endpoint."}}"#
                    .to_owned(),
            ),
        }
    }))
    .await;
    let registry = ModelRegistry::from_vars(&vars(&endpoint, None)).unwrap();
    let model = registry.get("azure-openai").unwrap();
    let error = model.chat(ChatRequest::new("gpt-4o-prod", vec![Message::user("hi")])).await.err().unwrap();
    assert!(matches!(error, LlmError::Auth(_)), "{error:?}");
    assert!(!error.to_string().contains(KEY));
    let error = model.chat(ChatRequest::new("missing", vec![Message::user("hi")])).await.err().unwrap();
    assert!(
        error.to_string().contains("DeploymentNotFound") || error.to_string().contains("does not exist"),
        "{error}"
    );
    assert!(!error.to_string().contains(KEY));
}

#[test]
fn azure_needs_both_variables() {
    let only_key = vec![("AZURE_OPENAI_API_KEY".to_owned(), KEY.to_owned())];
    let registry = ModelRegistry::from_vars(&only_key).unwrap();
    let error = registry.get("azure-openai").err().unwrap().to_string();
    assert!(error.contains("AZURE_OPENAI_ENDPOINT"), "{error}");
    assert!(!error.contains(KEY));
    let bad = vec![
        ("AZURE_OPENAI_ENDPOINT".to_owned(), "http://acme.openai.azure.com".to_owned()),
        ("AZURE_OPENAI_API_KEY".to_owned(), KEY.to_owned()),
    ];
    assert!(matches!(ModelRegistry::from_vars(&bad), Err(LlmError::Config(_))), "plain http to Azure is refused");
}

#[tokio::test]
async fn deepseek_from_env_sends_the_key_as_a_bearer_token() {
    let (base, log) = serve(Arc::new(|_| azure_ok())).await;
    let vars = vec![
        ("DEEPSEEK_API_KEY".to_owned(), "ds-secret\n".to_owned()),
        ("DEEPSEEK_BASE_URL".to_owned(), format!("{base}/v1")),
    ];
    let registry = ModelRegistry::from_vars(&vars).unwrap();
    let request = ChatRequest::new("deepseek-chat", vec![Message::user("hi")]).with_max_tokens(9);
    let response = collect(registry.get("deepseek").unwrap().chat(request).await.unwrap(), |_| {}).await.unwrap();
    assert_eq!(response.text, "hello");
    let seen = log.lock().unwrap().clone();
    assert_eq!(seen[0].path, "/v1/chat/completions");
    assert_eq!(seen[0].header("authorization"), Some("Bearer ds-secret"));
    let body: serde_json::Value = serde_json::from_str(&seen[0].body).unwrap();
    assert_eq!(body["model"], "deepseek-chat");
    assert_eq!(body["max_tokens"], 9, "DeepSeek takes max_tokens");
}

#[test]
fn deepseek_defaults_to_its_own_endpoint_and_needs_a_key() {
    let registry = ModelRegistry::from_vars(&[("DEEPSEEK_API_KEY".to_owned(), "k".to_owned())]).unwrap();
    let debug = format!("{:?}", registry.get("deepseek").unwrap());
    assert!(debug.contains("https://api.deepseek.com/v1") && !debug.contains("\"k\""), "{debug}");
    let only_url = vec![("DEEPSEEK_BASE_URL".to_owned(), "https://api.deepseek.com/v1".to_owned())];
    assert!(ModelRegistry::from_vars(&only_url).unwrap().get("deepseek").is_err());
}

#[test]
fn deepseek_named_the_older_way_keeps_working() {
    let vars = vec![
        ("DEEPSEEK_API_KEY".to_owned(), "k".to_owned()),
        ("GRAPHRT_OPENAI_COMPAT_DEEPSEEK_BASE_URL".to_owned(), "https://proxy.example/v1".to_owned()),
        ("GRAPHRT_OPENAI_COMPAT_DEEPSEEK_API_KEY".to_owned(), "k2".to_owned()),
    ];
    let registry = ModelRegistry::from_vars(&vars).unwrap();
    assert!(format!("{:?}", registry.get("deepseek").unwrap()).contains("https://proxy.example/v1"));
}

/// Graphrt Credit on a host (an agent a Studio team put online): `GRAPHRT_ROUTER_*` make the `graphrt`
/// provider, which sends the service token as the bearer and the team and the member in the router's headers.
#[tokio::test]
async fn the_router_provider_sends_the_token_the_team_and_the_member() {
    let (router, log) = serve(Arc::new(|_| azure_ok())).await;
    let vars: Vec<(String, String)> = [
        ("GRAPHRT_ROUTER_URL", format!("{router}/v1")),
        ("GRAPHRT_ROUTER_TOKEN", "grt_team_token_0123456789\n".to_owned()),
        ("GRAPHRT_ROUTER_TEAM", "ws_core".to_owned()),
        ("GRAPHRT_ROUTER_ACTOR", "acct_publisher".to_owned()),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect();
    let registry = ModelRegistry::from_vars(&vars).unwrap();
    let request = ChatRequest::new("gemini-3.5-flash-lite", vec![Message::user("hi")]);
    let response = collect(registry.get("graphrt").unwrap().chat(request).await.unwrap(), |_| {}).await.unwrap();
    assert_eq!(response.text, "hello");
    let seen = log.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/v1/chat/completions");
    assert_eq!(seen[0].header("authorization"), Some("Bearer grt_team_token_0123456789"));
    assert_eq!(seen[0].header("x-graphrt-team"), Some("ws_core"));
    assert_eq!(seen[0].header("x-graphrt-actor"), Some("acct_publisher"));
    let body: serde_json::Value = serde_json::from_str(&seen[0].body).unwrap();
    assert_eq!(body["model"], "gemini-3.5-flash-lite");
}
