//! Model errors and their mapping to node errors.

use graphrt_core::NodeError;

/// Error raised by a model provider.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LlmError {
    /// Invalid or missing credentials / permissions.
    #[error("authentication failed: {0}")]
    Auth(String),
    /// Too many requests. `retry_after_ms` comes from the provider's `retry-after` header.
    #[error("rate limited: {message}")]
    RateLimit { message: String, retry_after_ms: Option<u64> },
    /// The account behind the credentials has no credit or quota left (billing
    /// problem, exhausted plan). Waiting does not fix it, unlike a rate limit.
    #[error("quota exhausted: {0}")]
    Quota(String),
    /// HTTP 402: the service in front of the model (Graphrt credit, a billing
    /// proxy) refuses the call until someone pays, confirms or raises a limit.
    /// The text is the service's own message, kept verbatim so callers can
    /// read its code word (`insufficient_credit`, `confirm_required`...). Unlike
    /// [`LlmError::Quota`] it never retries and never fails over: another model
    /// behind the same bill is refused too, and one behind another bill would
    /// spend money the person did not choose to spend on this call.
    #[error("payment required: {0}")]
    PaymentRequired(String),
    /// The prompt does not fit into the model's context window.
    #[error("context length exceeded: {0}")]
    ContextLength(String),
    /// The provider rejected the request (invalid parameters, unknown model...).
    #[error("bad request: {0}")]
    BadRequest(String),
    /// Provider-side failure (5xx, overloaded).
    #[error("server error ({status}): {message}")]
    Server { status: u16, message: String },
    /// Connection, TLS or timeout failure.
    #[error("network error: {0}")]
    Network(String),
    /// The response could not be decoded.
    #[error("invalid response: {0}")]
    Decode(String),
    /// Local misconfiguration (unknown provider, missing API key...).
    #[error("configuration error: {0}")]
    Config(String),
}

impl LlmError {
    /// Whether retrying the same request may succeed.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            LlmError::RateLimit { .. } | LlmError::Server { .. } | LlmError::Network(_) | LlmError::Decode(_)
        )
    }

    /// Stable machine-readable kind.
    pub fn kind(&self) -> &'static str {
        match self {
            LlmError::Auth(_) => "model_auth",
            LlmError::RateLimit { .. } => "model_rate_limit",
            // Same stable kind as `Quota`: both mean "out of credit" to a person
            // (Desktop maps `model_quota` to its out-of-credit help). Tell them
            // apart by the variant, not the kind.
            LlmError::Quota(_) | LlmError::PaymentRequired(_) => "model_quota",
            LlmError::ContextLength(_) => "model_context_length",
            LlmError::BadRequest(_) => "model_bad_request",
            LlmError::Server { .. } => "model_server",
            LlmError::Network(_) => "model_network",
            LlmError::Decode(_) => "model_decode",
            LlmError::Config(_) => "model_config",
        }
    }

    /// Classify an HTTP error response.
    pub fn from_status(status: u16, body: &str, retry_after_ms: Option<u64>) -> Self {
        let message = summarize_body(body);
        let lowered = body.to_ascii_lowercase();
        if status == 402 {
            return LlmError::PaymentRequired(message);
        }
        if is_quota_failure(status, &lowered) {
            return LlmError::Quota(message);
        }
        match status {
            401 | 403 => LlmError::Auth(message),
            429 => LlmError::RateLimit { message, retry_after_ms },
            408 => LlmError::Network(message),
            400 | 404 | 413 | 422
                if lowered.contains("context_length")
                    || lowered.contains("context length")
                    || lowered.contains("maximum context")
                    || lowered.contains("prompt is too long")
                    || lowered.contains("too many tokens") =>
            {
                LlmError::ContextLength(message)
            }
            413 => LlmError::ContextLength(message),
            s if s >= 500 => LlmError::Server { status: s, message },
            _ => LlmError::BadRequest(message),
        }
    }
}

/// Whether an error response says the account is out of credit or quota (as
/// opposed to a per-minute rate limit). `lowered` is the lowercased body or error tag.
///
/// Only unambiguous provider wording counts: OpenAI `insufficient_quota` /
/// "exceeded your current quota", Anthropic "credit balance is too low" and
/// `billing_error`. A plain 429 stays a rate limit, and HTTP 402 is
/// [`LlmError::PaymentRequired`], not a quota.
pub(crate) fn is_quota_failure(status: u16, lowered: &str) -> bool {
    if !matches!(status, 0 | 400 | 403 | 429) {
        return false;
    }
    is_quota_text(lowered)
}

/// The wording part of [`is_quota_failure`], for errors that carry no status.
pub(crate) fn is_quota_text(lowered: &str) -> bool {
    const MARKERS: [&str; 7] = [
        "insufficient_quota",
        "exceeded your current quota",
        "credit balance is too low",
        "billing_error",
        "billing_hard_limit_reached",
        "billing_not_active",
        "insufficient credits",
    ];
    MARKERS.iter().any(|marker| lowered.contains(marker))
}

/// Extract a readable message from an error body, capped in length.
fn summarize_body(body: &str) -> String {
    const MAX: usize = 1000;
    let parsed: Option<String> = serde_json::from_str::<serde_json::Value>(body).ok().and_then(|v| {
        let err = v.get("error").unwrap_or(&v);
        err.get("message").and_then(|m| m.as_str()).map(str::to_owned).or_else(|| err.as_str().map(str::to_owned))
    });
    let text = parsed.unwrap_or_else(|| body.trim().to_owned());
    if text.chars().count() > MAX {
        let mut cut: String = text.chars().take(MAX).collect();
        cut.push('…');
        cut
    } else {
        text
    }
}

impl From<LlmError> for NodeError {
    fn from(e: LlmError) -> Self {
        let kind = e.kind();
        let mut message = e.to_string();
        if let LlmError::RateLimit { retry_after_ms: Some(ms), .. } = &e {
            message.push_str(&format!(" (retry after {ms} ms)"));
        }
        let retry_after_ms = match &e {
            LlmError::RateLimit { retry_after_ms, .. } => *retry_after_ms,
            _ => None,
        };
        let error = if e.is_retryable() { NodeError::new(kind, message) } else { NodeError::fatal(kind, message) };
        error.with_retry_after(retry_after_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification() {
        assert!(matches!(LlmError::from_status(401, "", None), LlmError::Auth(_)));
        let rl = LlmError::from_status(429, r#"{"error":{"message":"slow down"}}"#, Some(2000));
        assert_eq!(rl, LlmError::RateLimit { message: "slow down".into(), retry_after_ms: Some(2000) });
        assert!(rl.is_retryable());
        let ctx =
            LlmError::from_status(400, r#"{"error":{"code":"context_length_exceeded","message":"too long"}}"#, None);
        assert!(matches!(ctx, LlmError::ContextLength(_)));
        assert!(!ctx.is_retryable());
        assert!(matches!(LlmError::from_status(400, "nope", None), LlmError::BadRequest(_)));
        // A plain 429 without quota wording stays a rate limit.
        assert!(matches!(LlmError::from_status(429, "Too Many Requests", None), LlmError::RateLimit { .. }));
        assert!(matches!(LlmError::from_status(529, "overloaded", None), LlmError::Server { status: 529, .. }));
    }

    #[test]
    fn node_error_retryability() {
        let n: NodeError = LlmError::Server { status: 500, message: "x".into() }.into();
        assert!(n.retryable);
        assert_eq!(n.kind, "model_server");
        let n: NodeError = LlmError::BadRequest("x".into()).into();
        assert!(!n.retryable);
        let n: NodeError = LlmError::RateLimit { message: "x".into(), retry_after_ms: Some(5) }.into();
        assert!(n.message.contains("retry after 5 ms"));
    }

    #[test]
    fn out_of_credit_responses_are_quota_errors() {
        let openai = r#"{"error":{"message":"You exceeded your current quota, please check your plan and billing details.","type":"insufficient_quota","code":"insufficient_quota"}}"#;
        let anthropic = r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API."}}"#;
        for (status, body) in [(429, openai), (400, anthropic), (403, r#"{"error":{"code":"billing_not_active"}}"#)] {
            let error = LlmError::from_status(status, body, Some(1000));
            assert!(matches!(error, LlmError::Quota(_)), "{status} {body}: {error:?}");
            let node: NodeError = error.into();
            assert_eq!(node.kind, "model_quota");
            assert!(!node.retryable, "waiting does not add credit");
            assert_eq!(node.retry_after_ms, None);
        }
    }

    #[test]
    fn a_402_is_payment_required_with_the_service_message_intact() {
        // The router's body: the message starts with its code word, which Desktop reads.
        let router = r#"{"error":{"code":"insufficient_credit","message":"insufficient_credit: not enough credit for this request","resumable":true}}"#;
        for body in [router, "{}", "payment required", r#"{"error":{"message":"insufficient_quota"}}"#] {
            let error = LlmError::from_status(402, body, Some(1000));
            assert!(matches!(error, LlmError::PaymentRequired(_)), "{body}: {error:?}");
            assert!(!error.is_retryable(), "paying is not a retry");
            let node: NodeError = error.into();
            assert_eq!(node.kind, "model_quota", "the kind Desktop and flows already know");
            assert!(!node.retryable);
            assert_eq!(node.retry_after_ms, None);
        }
        let error = LlmError::from_status(402, router, None);
        assert_eq!(error, LlmError::PaymentRequired("insufficient_credit: not enough credit for this request".into()));
        assert_eq!(error.to_string(), "payment required: insufficient_credit: not enough credit for this request");
    }

    #[test]
    fn quota_wording_on_other_statuses_is_not_a_quota_error() {
        // Bad keys and server faults keep their kinds even if the text mentions billing words.
        assert!(matches!(LlmError::from_status(401, "insufficient_quota", None), LlmError::Auth(_)));
        assert!(matches!(LlmError::from_status(500, "insufficient_quota", None), LlmError::Server { .. }));
    }
}
