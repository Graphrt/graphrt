//! Which failures a YAML edit can fix.
//!
//! A node fails for two kinds of reasons. Something *outside* the workflow
//! changed under it (a column was renamed, a date comes in another format, an
//! endpoint moved): the workflow can be edited to match. Or something is wrong
//! that no edit of the workflow fixes (a key was rejected, a quota ran out, the
//! network is down, the logic is wrong): a proposal would be a guess at best and
//! a way around a control at worst. [`classify`] tells them apart, and only the
//! first kind is ever sent to a model.
//!
//! The decision reads the error the node reported (its `kind` and message) and
//! nothing a model said. When the evidence is thin the answer is "not
//! healable": a failure that is not understood gets no proposal.

use std::fmt;

/// A node that failed, as the engine reported it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// The node that failed.
    pub node_id: String,
    /// Its kind, such as `http-request` or `code`. Empty when unknown.
    pub node_type: String,
    /// The machine-readable error category (`http_status`, `code_error`...).
    pub kind: String,
    /// The error message.
    pub message: String,
}

/// What changed outside the workflow, when a failure is one an edit can fix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The shape or the format of the data changed: a type, a date format, a layout.
    SchemaChanged,
    /// A field the workflow reads is gone or has another name.
    FieldMissing,
    /// An endpoint or a parameter of a service changed.
    EndpointChanged,
}

/// Why a failure is not one an edit of the workflow can fix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocker {
    /// A credential was refused, expired or is missing.
    Credentials,
    /// A quota, a rate limit or a budget ran out.
    Quota,
    /// The network or the remote service is down or too slow.
    Network,
    /// The platform or a plugin failed, or an egress or other policy refused the call.
    Platform,
    /// The workflow itself is wrong (a bug in its logic or its configuration).
    Logic,
    /// The error is not understood well enough to propose anything.
    Unknown,
}

/// The decision about one failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// An edit may fix it.
    Healable(Cause),
    /// No edit of the workflow fixes it.
    NotHealable(Blocker),
}

impl Cause {
    /// A short name for reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SchemaChanged => "data format changed",
            Self::FieldMissing => "a field is missing or renamed",
            Self::EndpointChanged => "an endpoint or parameter changed",
        }
    }
}

impl Blocker {
    /// A short name for reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Credentials => "credentials",
            Self::Quota => "quota or limits",
            Self::Network => "network or remote service",
            Self::Platform => "platform, plugin or policy",
            Self::Logic => "logic or configuration",
            Self::Unknown => "not understood",
        }
    }

    /// What to tell the person: why no fix is proposed, and what to do instead.
    pub fn advice(self) -> &'static str {
        match self {
            Self::Credentials => {
                "a credential was refused or is missing. Fix the key or the permission, no edit of the workflow helps"
            }
            Self::Quota => "a quota, a rate limit or a budget ran out. Raise it or wait, no edit of the workflow helps",
            Self::Network => {
                "the network or the remote service failed. Run it again later, no edit of the workflow helps"
            }
            Self::Platform => {
                "the platform, a plugin or a policy refused the call. Fix that, no edit of the workflow helps"
            }
            Self::Logic => "the workflow's own logic or configuration is wrong. A person has to decide how to fix it",
            Self::Unknown => "the error is not one that a data or endpoint change explains, so nothing is proposed",
        }
    }
}

impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Display for Blocker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Decide whether `failure` is one an edit of the workflow can fix.
pub fn classify(failure: &Failure) -> Verdict {
    let kind = failure.kind.to_ascii_lowercase();
    let text = failure.message.to_ascii_lowercase();

    // What no edit can fix comes first: it wins over any wording that looks like a data problem.
    if let Some(blocker) = blocker_of_kind(&kind) {
        return Verdict::NotHealable(blocker);
    }
    if contains_any(&text, CREDENTIAL_WORDS) {
        return Verdict::NotHealable(Blocker::Credentials);
    }
    if contains_any(&text, QUOTA_WORDS) {
        return Verdict::NotHealable(Blocker::Quota);
    }
    if kind == "http_status" {
        return classify_http(&text);
    }
    if contains_any(&text, NETWORK_WORDS) {
        return Verdict::NotHealable(Blocker::Network);
    }

    match kind.as_str() {
        "template" | "condition" | "filter" | "type_mismatch" | "invalid_output" | "invalid_input" => {
            data_cause(&text).map_or(Verdict::NotHealable(Blocker::Logic), Verdict::Healable)
        }
        "code_error" => {
            // A script that throws is usually a bug of its own. Only a script that
            // read something that is not there is a data problem.
            if contains_any(&text, MISSING_WORDS) {
                Verdict::Healable(Cause::FieldMissing)
            } else {
                Verdict::NotHealable(Blocker::Logic)
            }
        }
        "structured_output" | "model_decode" | "classification" | "grounding" | "invalid_config" | "config"
        | "graph" | "unusable_workflow" | "invalid_branch" | "tool_not_found" | "missing_subgraph"
        | "unknown_workflow" => Verdict::NotHealable(Blocker::Logic),
        // Plugins and anything else name their own kinds: judge by what the message says.
        _ => data_cause(&text).map_or(Verdict::NotHealable(Blocker::Unknown), Verdict::Healable),
    }
}

fn blocker_of_kind(kind: &str) -> Option<Blocker> {
    match kind {
        "sandbox_auth" | "env_refused" => Some(Blocker::Credentials),
        "limit_exceeded" | "resource_limit" | "response_too_large" | "price_missing" => Some(Blocker::Quota),
        "timeout"
        | "timeout_no_response"
        | "connect_timeout"
        | "connection_refused"
        | "dns"
        | "http"
        | "connection"
        | "http_client"
        | "model_server"
        | "plugin_transport" => Some(Blocker::Network),
        "egress_blocked" | "sandbox" | "panic" | "wasm_internal" | "plugin_start" | "plugin_crashed"
        | "plugin_closed" | "plugin_protocol" | "missing_service" | "missing_feature" | "aborted" => {
            Some(Blocker::Platform)
        }
        _ => None,
    }
}

/// A reply of an HTTP service: the status says what to do.
fn classify_http(text: &str) -> Verdict {
    match http_status(text) {
        Some(401 | 403 | 407) => Verdict::NotHealable(Blocker::Credentials),
        Some(402 | 429) => Verdict::NotHealable(Blocker::Quota),
        Some(408 | 500..=599) => Verdict::NotHealable(Blocker::Network),
        // The thing asked for moved, or the way of asking is no longer accepted.
        Some(404 | 405 | 410 | 301 | 308) => Verdict::Healable(Cause::EndpointChanged),
        // A refused request is a parameter problem only when the body says so.
        Some(400 | 409 | 415 | 422) if contains_any(text, PARAMETER_WORDS) => Verdict::Healable(Cause::EndpointChanged),
        Some(_) | None => Verdict::NotHealable(Blocker::Unknown),
    }
}

/// The status of a message such as `HTTP 404 from api.example.com: ...`.
fn http_status(text: &str) -> Option<u16> {
    let rest = text.split("http ").nth(1)?;
    rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// What changed in the data, read from what a node says about its input.
fn data_cause(text: &str) -> Option<Cause> {
    if contains_any(text, MISSING_WORDS) {
        return Some(Cause::FieldMissing);
    }
    if contains_any(text, FORMAT_WORDS) {
        return Some(Cause::SchemaChanged);
    }
    None
}

fn contains_any(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.contains(word))
}

const CREDENTIAL_WORDS: &[&str] = &[
    "unauthorized",
    "unauthorised",
    "forbidden",
    "invalid api key",
    "invalid_api_key",
    "incorrect api key",
    "authentication",
    "permission denied",
    "access denied",
    "access_denied",
    "invalid token",
    "token expired",
    "expired token",
    "bad credentials",
    "credential",
    "not authorized",
    "invalid_client",
];

const QUOTA_WORDS: &[&str] = &[
    "quota",
    "rate limit",
    "rate_limit",
    "too many requests",
    "insufficient_quota",
    "billing",
    "exceeded your current",
    "payment required",
    "throttl",
];

const NETWORK_WORDS: &[&str] = &[
    "connection refused",
    "connection reset",
    "connection closed",
    "timed out",
    "timeout",
    "dns error",
    "failed to lookup",
    "name resolution",
    "network is unreachable",
    "no route to host",
    "tls handshake",
    "certificate",
    "broken pipe",
];

/// A field or a key that is not where the workflow looks for it.
const MISSING_WORDS: &[&str] = &[
    "undefined",
    "is not defined",
    "cannot read prop",
    "keyerror",
    "key error",
    "no such field",
    "no such column",
    "no such key",
    "unknown field",
    "unknown column",
    "column",
    "missing field",
    "missing key",
    "missing output",
    "missing required",
    "not found",
    "does not exist",
    "no attribute",
    "has no field",
    "variable `",
];

/// A value that is not in the format the workflow expects.
const FORMAT_WORDS: &[&str] = &[
    "invalid date",
    "invalid time",
    "date format",
    "strptime",
    "strftime",
    "cannot parse",
    "failed to parse",
    "could not parse",
    "parse error",
    "unexpected type",
    "expected a",
    "expected an",
    "expected number",
    "expected string",
    "expected object",
    "expected array",
    "is not a number",
    "not a valid",
    "invalid result json",
    "invalid json",
    "type mismatch",
    "mismatch",
    "cannot convert",
    "cannot be converted",
    "invalid type",
    "wrong type",
    "unsupported format",
    "encoding",
    "invalid output",
];

/// A service that tells which parameter it no longer takes.
const PARAMETER_WORDS: &[&str] = &[
    "unknown",
    "unsupported",
    "unrecognized",
    "unrecognised",
    "deprecated",
    "no longer",
    "renamed",
    "required",
    "missing",
    "invalid parameter",
    "invalid param",
    "invalid field",
    "not allowed",
    "schema",
    "parameter",
    "version",
    "unexpected",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(node_type: &str, kind: &str, message: &str) -> Failure {
        Failure { node_id: "n".into(), node_type: node_type.into(), kind: kind.into(), message: message.into() }
    }

    fn verdict(kind: &str, message: &str) -> Verdict {
        classify(&failure("", kind, message))
    }

    #[test]
    fn a_renamed_field_read_by_a_script_is_healable() {
        assert_eq!(
            verdict("code_error", "TypeError: cannot read property 'amount' of undefined"),
            Verdict::Healable(Cause::FieldMissing)
        );
    }

    #[test]
    fn a_script_that_throws_for_its_own_reasons_is_a_logic_bug() {
        assert_eq!(verdict("code_error", "Error: total must be positive"), Verdict::NotHealable(Blocker::Logic));
    }

    #[test]
    fn a_missing_output_of_a_node_is_a_missing_field() {
        assert_eq!(verdict("invalid_output", "missing output `total`"), Verdict::Healable(Cause::FieldMissing));
    }

    #[test]
    fn a_date_that_does_not_parse_is_a_format_change() {
        assert_eq!(verdict("invalid_input", "cannot parse date `03/12/2026`"), Verdict::Healable(Cause::SchemaChanged));
    }

    #[test]
    fn a_moved_endpoint_is_healable() {
        assert_eq!(
            verdict("http_status", "HTTP 404 from api.example.com: not found"),
            Verdict::Healable(Cause::EndpointChanged)
        );
        assert_eq!(
            verdict("http_status", "HTTP 410 from api.example.com: gone"),
            Verdict::Healable(Cause::EndpointChanged)
        );
    }

    #[test]
    fn a_refused_request_is_healable_only_when_the_body_names_a_parameter() {
        assert_eq!(
            verdict("http_status", "HTTP 422 from api.example.com: unknown parameter `customer_id`, use `customer`"),
            Verdict::Healable(Cause::EndpointChanged)
        );
        assert_eq!(
            verdict("http_status", "HTTP 400 from api.example.com: oops"),
            Verdict::NotHealable(Blocker::Unknown)
        );
    }

    #[test]
    fn wrong_credentials_are_never_healable() {
        assert_eq!(
            verdict("http_status", "HTTP 401 from api.example.com: invalid api key"),
            Verdict::NotHealable(Blocker::Credentials)
        );
        assert_eq!(
            verdict("http_status", "HTTP 403 from api.example.com: "),
            Verdict::NotHealable(Blocker::Credentials)
        );
        // Wording wins over a kind that would otherwise look like a data problem.
        assert_eq!(
            verdict("invalid_input", "column `token` not found: Unauthorized"),
            Verdict::NotHealable(Blocker::Credentials)
        );
        assert_eq!(verdict("sandbox_auth", "rejected"), Verdict::NotHealable(Blocker::Credentials));
    }

    #[test]
    fn quota_and_limits_are_never_healable() {
        assert_eq!(
            verdict("http_status", "HTTP 429 from api.example.com: slow down"),
            Verdict::NotHealable(Blocker::Quota)
        );
        assert_eq!(
            verdict("model", "You exceeded your current quota, please check your plan and billing details"),
            Verdict::NotHealable(Blocker::Quota)
        );
        assert_eq!(verdict("limit_exceeded", "token budget used up"), Verdict::NotHealable(Blocker::Quota));
    }

    #[test]
    fn network_failures_are_never_healable() {
        assert_eq!(verdict("timeout", "node timed out after 1000 ms"), Verdict::NotHealable(Blocker::Network));
        for kind in ["timeout_no_response", "connect_timeout", "connection_refused", "dns"] {
            assert_eq!(verdict(kind, "koneksi gagal"), Verdict::NotHealable(Blocker::Network), "{kind}");
        }
        assert_eq!(
            verdict("http", "error sending request: connection refused"),
            Verdict::NotHealable(Blocker::Network)
        );
        assert_eq!(
            verdict("http_status", "HTTP 503 from api.example.com: down"),
            Verdict::NotHealable(Blocker::Network)
        );
    }

    #[test]
    fn platform_and_policy_failures_are_never_healable() {
        assert_eq!(verdict("egress_blocked", "host is private"), Verdict::NotHealable(Blocker::Platform));
        assert_eq!(verdict("plugin_crashed", "exited"), Verdict::NotHealable(Blocker::Platform));
    }

    #[test]
    fn what_is_not_understood_gets_no_proposal() {
        assert_eq!(verdict("something_new", "it broke"), Verdict::NotHealable(Blocker::Unknown));
    }

    #[test]
    fn a_plugin_reports_a_missing_column_in_its_own_words() {
        assert_eq!(
            verdict("csv_error", "column `Amount` not found in the file"),
            Verdict::Healable(Cause::FieldMissing)
        );
    }

    #[test]
    fn model_output_problems_are_not_data_changes() {
        assert_eq!(verdict("structured_output", "answer is not valid JSON"), Verdict::NotHealable(Blocker::Logic));
    }
}
