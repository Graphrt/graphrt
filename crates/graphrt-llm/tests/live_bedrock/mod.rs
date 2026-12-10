//! The AWS Bedrock model the runtime live tests run against (`live_budget`,
//! `live_context`, `live_memory`, `live_subagents`).
//!
//! Opt-in twice: `GRAPHRT_LIVE_PROVIDERS=1`, and `AWS_BEARER_TOKEN_BEDROCK` or
//! `AWS_ACCESS_KEY_ID` + `AWS_SECRET_ACCESS_KEY` (+ `AWS_SESSION_TOKEN`), with
//! `AWS_REGION` (default `us-east-1`). Without them a test prints a skip line and passes.
//!
//! | Kind | Default model | Override |
//! |---|---|---|
//! | fast and cheap | `us.anthropic.claude-haiku-4-5-20251001-v1:0` | `GRAPHRT_LIVE_BEDROCK_MODEL` |
//! | quality | the same Claude Haiku 4.5 | `GRAPHRT_LIVE_BEDROCK_QUALITY_MODEL` |
//!
//! Tests run on the cheap model by default, the quality tests too: the AWS credit has to last.
//! Claude Sonnet is for a final check that needs it, asked for by name:
//! `GRAPHRT_LIVE_BEDROCK_QUALITY_MODEL=us.anthropic.claude-sonnet-4-6`.
//!
//! The account the nightly runs use allows 10 requests a minute per model, so the
//! model is wrapped in [`Paced`]: a request refused with a rate limit waits and is
//! sent again instead of failing the test.
//!
//! Credential values are never printed: they travel in a signed header and
//! [`fail`] scrubs them from any error before it reaches a panic message.

#![allow(dead_code, clippy::panic, clippy::print_stdout)]

use std::fmt::Display;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use graphrt_llm::{ChatModel, ChatRequest, ChatStream, LlmError, ModelRegistry};

/// Environment variable that switches the live tests on.
pub const LIVE_SWITCH: &str = "GRAPHRT_LIVE_PROVIDERS";
/// Provider name the tests register the model under.
pub const PROVIDER: &str = "bedrock";
/// Claude Haiku 4.5 through the `us.` inference profile (requests served in US regions).
pub const FAST_MODEL: &str = "us.anthropic.claude-haiku-4-5-20251001-v1:0";
/// The model of the quality tests: Claude Haiku 4.5 too, so that no test spends on Claude
/// Sonnet unless `GRAPHRT_LIVE_BEDROCK_QUALITY_MODEL` names it.
pub const QUALITY_MODEL: &str = FAST_MODEL;

/// A Bedrock model built from the environment, and the credential values it read.
pub struct LiveBedrock {
    pub model: Arc<dyn ChatModel>,
    secrets: Vec<String>,
}

impl LiveBedrock {
    /// The model and the variables it came from, or `None` (after printing why)
    /// when the live tests are off or no credentials are set.
    pub fn from_env(test: &str) -> Option<Self> {
        if std::env::var(LIVE_SWITCH).ok().as_deref() != Some("1") {
            println!("skipping live {test} test (set {LIVE_SWITCH}=1 and AWS Bedrock credentials to run)");
            return None;
        }
        let read = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        let has_keys = read("AWS_ACCESS_KEY_ID").is_some() && read("AWS_SECRET_ACCESS_KEY").is_some();
        if read("AWS_BEARER_TOKEN_BEDROCK").is_none() && !has_keys {
            println!(
                "skipping live {test} test: AWS_BEARER_TOKEN_BEDROCK or AWS_ACCESS_KEY_ID + AWS_SECRET_ACCESS_KEY is not set"
            );
            return None;
        }
        let mut vars: Vec<(String, String)> = [
            "AWS_BEARER_TOKEN_BEDROCK",
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
            "AWS_REGION",
            "BEDROCK_ENDPOINT_URL",
        ]
        .iter()
        .filter_map(|name| read(name).map(|value| ((*name).to_owned(), value)))
        .collect();
        if !vars.iter().any(|(name, _)| name == "AWS_REGION") {
            vars.push(("AWS_REGION".to_owned(), "us-east-1".to_owned()));
        }
        let secrets: Vec<String> = vars
            .iter()
            .filter(|(name, _)| name != "AWS_REGION" && name != "BEDROCK_ENDPOINT_URL")
            .map(|(_, value)| value.clone())
            .collect();
        let registry = ModelRegistry::from_vars(&vars).unwrap_or_else(|e| scrubbed_panic(&secrets, "bedrock", e));
        let model = registry.get(PROVIDER).unwrap_or_else(|e| scrubbed_panic(&secrets, "bedrock", e));
        Some(Self { model: Arc::new(Paced(model)), secrets })
    }

    /// A registry with the model under [`PROVIDER`].
    pub fn registry(&self) -> ModelRegistry {
        ModelRegistry::new().with(PROVIDER, Arc::clone(&self.model))
    }

    /// Panic with `error`, scrubbed of every credential value that was read.
    pub fn fail(&self, context: &str, error: impl Display) -> ! {
        scrubbed_panic(&self.secrets, context, error)
    }
}

fn scrubbed_panic(secrets: &[String], context: &str, error: impl Display) -> ! {
    let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
    panic!("{context}: {}", graphrt_core::redact::redact_secrets(&error.to_string(), &secrets));
}

/// The fast model: `GRAPHRT_LIVE_BEDROCK_MODEL` or [`FAST_MODEL`]. An empty
/// value (a workflow variable that is not set) means the default.
pub fn fast_model() -> String {
    model_from("GRAPHRT_LIVE_BEDROCK_MODEL", FAST_MODEL)
}

/// The quality model: `GRAPHRT_LIVE_BEDROCK_QUALITY_MODEL` or [`QUALITY_MODEL`].
pub fn quality_model() -> String {
    model_from("GRAPHRT_LIVE_BEDROCK_QUALITY_MODEL", QUALITY_MODEL)
}

fn model_from(variable: &str, default: &str) -> String {
    std::env::var(variable).ok().filter(|name| !name.is_empty()).unwrap_or_else(|| default.to_owned())
}

/// Attempts of one request refused with a rate limit, the first included.
const RATE_LIMIT_ATTEMPTS: u32 = 8;
/// Wait before sending a rate limited request again, when the provider names none.
const RATE_LIMIT_WAIT: Duration = Duration::from_secs(10);

/// A model whose requests refused with a rate limit wait and are sent again:
/// a request quota of the test account is not a failure of the runtime.
#[derive(Debug)]
pub struct Paced(pub Arc<dyn ChatModel>);

impl ChatModel for Paced {
    fn chat(&self, request: ChatRequest) -> BoxFuture<'_, Result<ChatStream, LlmError>> {
        Box::pin(async move {
            let mut attempt = 1;
            loop {
                match self.0.chat(request.clone()).await {
                    Err(LlmError::RateLimit { retry_after_ms, .. }) if attempt < RATE_LIMIT_ATTEMPTS => {
                        let wait = retry_after_ms.map_or(RATE_LIMIT_WAIT, Duration::from_millis);
                        println!("rate limited (attempt {attempt} of {RATE_LIMIT_ATTEMPTS}), waiting {wait:?}");
                        tokio::time::sleep(wait).await;
                        attempt += 1;
                    }
                    other => return other,
                }
            }
        })
    }

    fn default_max_tokens(&self) -> Option<u32> {
        self.0.default_max_tokens()
    }
}
