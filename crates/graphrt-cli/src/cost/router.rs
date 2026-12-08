//! The graphrt-router calls behind `graphrt estimate` and `graphrt savings`:
//! `POST /v1/estimate`, `/v1/savings/plan` and `/v1/savings/recommend` (docs/savings.md of
//! Graphrt/graphrt-router). They are read only: they hold no credit and call no model.

use std::time::Duration;

use serde_json::Value;

use crate::args::RouterArgs;
use crate::error::CliError;

const URL_ENV: &str = "GRAPHRT_ROUTER_URL";
const TOKEN_ENV: &str = "GRAPHRT_ROUTER_TOKEN";
const TIMEOUT: Duration = Duration::from_secs(60);

pub struct Router {
    base: String,
    token: Option<String>,
    client: reqwest::Client,
}

impl Router {
    /// The router named by `--router-url` or `$GRAPHRT_ROUTER_URL`, with the token of
    /// `$GRAPHRT_ROUTER_TOKEN`.
    ///
    /// @throws CliError - no URL, or a URL that is not http(s).
    pub fn connect(args: &RouterArgs) -> Result<Self, CliError> {
        let url = args
            .router_url
            .clone()
            .or_else(|| std::env::var(URL_ENV).ok())
            .filter(|u| !u.trim().is_empty())
            .ok_or_else(|| {
                CliError::usage(format!(
                    "prices come from a graphrt-router: give `--router-url URL` or set ${URL_ENV} (and ${TOKEN_ENV} for its token)"
                ))
            })?;
        let token = std::env::var(TOKEN_ENV).ok().filter(|t| !t.trim().is_empty());
        Self::new(&url, token)
    }

    pub fn new(url: &str, token: Option<String>) -> Result<Self, CliError> {
        let base = url.trim().trim_end_matches('/').to_owned();
        if !(base.starts_with("http://") || base.starts_with("https://")) {
            return Err(CliError::usage("the router URL must start with http:// or https://"));
        }
        // rustls has no default provider in this build; installing it twice is harmless.
        let _already_installed = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .build()
            .map_err(|e| CliError::failed(format!("cannot build the HTTP client: {e}")))?;
        Ok(Self { base, token, client })
    }

    /// `POST /v1/<path>` with a JSON body.
    ///
    /// @throws CliError - the router is unreachable, refuses (its message is shown) or answers
    /// something that is not JSON.
    pub async fn post(&self, path: &str, body: &Value) -> Result<Value, CliError> {
        let mut request = self
            .client
            .post(format!("{}/v1/{path}", self.base))
            .header("content-type", "application/json")
            .body(body.to_string());
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.map_err(|e| {
            CliError::failed(format!("the router at {} cannot be reached: {}", self.base, e.without_url()))
        })?;
        let status = response.status();
        let text = response.text().await.map_err(|e| CliError::failed(format!("the router's answer was cut: {e}")))?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|_| CliError::failed(format!("the router answered {status} with something that is not JSON")))?;
        if status.is_success() {
            return Ok(value);
        }
        let message = value.pointer("/error/message").and_then(Value::as_str).unwrap_or("no message");
        let code = value.pointer("/error/code").and_then(Value::as_str).unwrap_or("error");
        Err(CliError::failed(format!("the router refused ({status}, {code}): {message}")))
    }
}
