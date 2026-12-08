//! What a recording keeps, and what a replay compares.
//!
//! * **Redaction** decides what is written to the file: authorization headers,
//!   cookies, API keys, tokens and passwords (by field name), `Bearer` and
//!   `Basic` credentials, `?api_key=` style query parameters, every secret
//!   value the host knows, and the fields the user names (`redact`).
//! * **Normalization** decides what a replay compares: object keys are sorted,
//!   UUIDs and timestamps inside text become placeholders, call ids of the
//!   model are ignored, and the fields the user names (`ignore`) are skipped.
//!   A changed prompt or argument still changes the comparison.
//!
//! A pattern is a dotted path over the recorded JSON (`messages.0.content`,
//! `*` for any one segment). A pattern without a dot matches that field name
//! at any depth (`request_id`), and `**.name` does the same explicitly.

use std::borrow::Cow;

use graphrt_core::redact::redact_secrets;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// What a redacted field is replaced with.
pub const REDACTED: &str = "[redacted]";
/// What an ignored field is replaced with in the comparison.
pub const IGNORED: &str = "<ignored>";
/// What a UUID inside a text becomes in the comparison.
pub const UUID_MARK: &str = "<uuid>";
/// What a date or timestamp inside a text becomes in the comparison.
pub const TIME_MARK: &str = "<timestamp>";
/// What the id of a model's tool call becomes in the comparison.
pub const CALL_ID_MARK: &str = "<call-id>";

/// Fields of a node call that differ from run to run and from machine to
/// machine: ignored by default.
const DEFAULT_IGNORE: [&str; 4] =
    ["inputs.sys.run_id", "inputs.sys.workflow_dir", "inputs.sys.run_dir", "budget_max_tokens"];

/// A pattern over recorded JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pattern {
    segments: Vec<String>,
    anywhere: bool,
}

impl Pattern {
    fn parse(raw: &str) -> Self {
        let raw = raw.trim();
        let (raw, forced) = match raw.strip_prefix("**.") {
            Some(rest) => (rest, true),
            None => (raw, false),
        };
        let segments: Vec<String> = raw.split('.').map(str::to_owned).collect();
        Self { anywhere: forced || segments.len() == 1, segments }
    }

    fn matches(&self, path: &[String]) -> bool {
        let part = |pattern: &str, actual: &str| pattern == "*" || pattern == actual;
        if self.anywhere {
            let n = self.segments.len();
            path.len() >= n && path.iter().rev().take(n).rev().zip(&self.segments).all(|(a, p)| part(p, a))
        } else {
            path.len() == self.segments.len() && path.iter().zip(&self.segments).all(|(a, p)| part(p, a))
        }
    }
}

/// Redaction and normalization rules of one recording session.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    redact: Vec<Pattern>,
    ignore: Vec<Pattern>,
    secrets: Vec<String>,
}

impl Rules {
    /// Rules with the default ignore list and the user's `redact` and `ignore` patterns.
    pub fn new(redact: &[String], ignore: &[String]) -> Self {
        let ignore = DEFAULT_IGNORE.iter().map(|p| Pattern::parse(p)).chain(ignore.iter().map(|p| Pattern::parse(p)));
        Self {
            redact: redact.iter().map(|p| Pattern::parse(p)).collect(),
            ignore: ignore.collect(),
            secrets: Vec::new(),
        }
    }

    /// Secret values (an API key from the environment, say) that are removed
    /// from every text, wherever they appear. Values shorter than four
    /// characters are not scrubbed.
    #[must_use]
    pub fn with_secrets(mut self, secrets: impl IntoIterator<Item = String>) -> Self {
        self.secrets = secrets.into_iter().filter(|s| s.len() >= graphrt_core::redact::MIN_SCRUB_LEN).collect();
        self
    }

    /// The form of `value` written to a recording.
    pub fn redacted(&self, value: &Value) -> Value {
        self.redact_at(value, &mut Vec::new())
    }

    fn redact_at(&self, value: &Value, path: &mut Vec<String>) -> Value {
        match value {
            Value::Object(map) => {
                let mut out = serde_json::Map::with_capacity(map.len());
                for (key, item) in map {
                    path.push(key.clone());
                    let hidden = is_sensitive_key(key) || self.redact.iter().any(|p| p.matches(path));
                    let item = if hidden && !item.is_null() {
                        Value::String(REDACTED.to_owned())
                    } else {
                        self.redact_at(item, path)
                    };
                    path.pop();
                    out.insert(key.clone(), item);
                }
                Value::Object(out)
            }
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        path.push(index.to_string());
                        let item = if self.redact.iter().any(|p| p.matches(path)) {
                            Value::String(REDACTED.to_owned())
                        } else {
                            self.redact_at(item, path)
                        };
                        path.pop();
                        item
                    })
                    .collect(),
            ),
            Value::String(text) => Value::String(self.scrub_text(text).into_owned()),
            other => other.clone(),
        }
    }

    /// Credentials inside one text.
    pub fn scrub_text<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let known = redact_secrets(text, &self.secrets);
        match scrub_credentials(&known) {
            Cow::Borrowed(_) => known,
            Cow::Owned(scrubbed) => Cow::Owned(scrubbed),
        }
    }

    /// The form of an already redacted `value` that a replay compares.
    pub fn canonical(&self, value: &Value) -> Value {
        self.canonical_at(value, &mut Vec::new())
    }

    fn canonical_at(&self, value: &Value, path: &mut Vec<String>) -> Value {
        match value {
            Value::Object(map) => {
                let mut entries: Vec<(&String, &Value)> = map.iter().collect();
                entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
                let mut out = serde_json::Map::with_capacity(entries.len());
                for (key, item) in entries {
                    path.push(key.clone());
                    let item = if self.ignore.iter().any(|p| p.matches(path)) {
                        Value::String(IGNORED.to_owned())
                    } else if is_call_id(path) {
                        Value::String(CALL_ID_MARK.to_owned())
                    } else {
                        self.canonical_at(item, path)
                    };
                    path.pop();
                    out.insert(key.clone(), item);
                }
                Value::Object(out)
            }
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        path.push(index.to_string());
                        let item = if self.ignore.iter().any(|p| p.matches(path)) {
                            Value::String(IGNORED.to_owned())
                        } else {
                            self.canonical_at(item, path)
                        };
                        path.pop();
                        item
                    })
                    .collect(),
            ),
            Value::String(text) => Value::String(scrub_volatile(text).into_owned()),
            other => other.clone(),
        }
    }

    /// The matching key of a call: a hash of its kind, target and canonical input.
    pub fn key(&self, kind: &str, target: &str, input: &Value) -> String {
        key_of(kind, target, &self.canonical(input))
    }
}

/// Hash of a call from its canonical input (32 hex digits).
pub fn key_of(kind: &str, target: &str, canonical: &Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(kind.as_bytes());
    hasher.update([0]);
    hasher.update(target.as_bytes());
    hasher.update([0]);
    hasher.update(canonical.to_string().as_bytes());
    hasher.finalize().iter().take(16).map(|b| format!("{b:02x}")).collect()
}

fn is_call_id(path: &[String]) -> bool {
    match path {
        [.., last] if last == "tool_call_id" => true,
        [.., calls, _, last] => calls == "tool_calls" && last == "id",
        _ => false,
    }
}

/// Whether a field name holds a credential: matched on the name alone, so a
/// field like `max_tokens` stays.
pub fn is_sensitive_key(key: &str) -> bool {
    let name = key.to_ascii_lowercase().replace('-', "_");
    const EXACT: [&str; 14] = [
        "authorization",
        "proxy_authorization",
        "cookie",
        "set_cookie",
        "x_api_key",
        "api_key",
        "apikey",
        "x_auth_token",
        "password",
        "passwd",
        "secret",
        "token",
        "private_key",
        "bearer",
    ];
    const SUFFIXES: [&str; 5] = ["_token", "_secret", "_password", "_api_key", "_apikey"];
    EXACT.contains(&name.as_str()) || SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

/// Query parameters that carry credentials.
const SENSITIVE_PARAMS: [&str; 8] =
    ["api_key", "apikey", "key", "token", "access_token", "secret", "password", "signature"];

/// Credentials inside a text: header lines (`Authorization: ...`), `Bearer` and
/// `Basic` tokens, and credential query parameters of URLs.
fn scrub_credentials(text: &str) -> Cow<'_, str> {
    let lines = scrub_header_lines(text);
    let schemes = scrub_schemes(&lines);
    let params = scrub_params(&schemes);
    if lines.len() == text.len()
        && matches!(lines, Cow::Borrowed(_))
        && matches!(schemes, Cow::Borrowed(_))
        && matches!(params, Cow::Borrowed(_))
    {
        return Cow::Borrowed(text);
    }
    Cow::Owned(params.into_owned())
}

/// `Name: value` lines whose name is a credential (`Authorization: ...`, `X-Api-Key: ...`).
fn scrub_header_lines(text: &str) -> Cow<'_, str> {
    if !text.contains(':') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let ending = line.get(body.len()..).unwrap_or("");
        match body.split_once(':') {
            Some((name, value))
                if !value.trim().is_empty()
                    && name.trim().len() < 40
                    && !name.trim().contains(char::is_whitespace)
                    && is_sensitive_key(name.trim()) =>
            {
                out.push_str(name);
                out.push_str(": ");
                out.push_str(REDACTED);
                out.push_str(ending);
                changed = true;
            }
            _ => out.push_str(line),
        }
    }
    if changed { Cow::Owned(out) } else { Cow::Borrowed(text) }
}

/// The token after `Bearer ` or `Basic ` when it looks like one (long, or with a digit).
fn scrub_schemes(text: &str) -> Cow<'_, str> {
    let lower = text.to_ascii_lowercase();
    if !lower.contains("bearer ") && !lower.contains("basic ") {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut changed = false;
    while cursor < text.len() {
        let found = ["bearer ", "basic "]
            .iter()
            .filter_map(|scheme| {
                lower.get(cursor..).and_then(|rest| rest.find(scheme)).map(|at| (cursor + at, scheme.len()))
            })
            .min();
        let Some((at, len)) = found else { break };
        let boundary = at == 0 || text.as_bytes().get(at - 1).is_some_and(|b| !b.is_ascii_alphanumeric());
        let token_start = at + len;
        let token_len = text.get(token_start..).map_or(0, |rest| {
            rest.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';')).unwrap_or(rest.len())
        });
        let token = text.get(token_start..token_start + token_len).unwrap_or("");
        // A whole value of the form `Bearer x` is a credential, whatever x is.
        let whole_value = at == 0 && token_start + token_len == text.len();
        let looks_like_token =
            whole_value || token.len() >= 16 || (token.len() >= 8 && token.chars().any(|c| c.is_ascii_digit()));
        out.push_str(text.get(cursor..token_start).unwrap_or(""));
        if boundary && looks_like_token {
            out.push_str(REDACTED);
            changed = true;
        } else {
            out.push_str(token);
        }
        cursor = token_start + token_len;
    }
    out.push_str(text.get(cursor..).unwrap_or(""));
    if changed { Cow::Owned(out) } else { Cow::Borrowed(text) }
}

/// `?api_key=...&token=...` of a URL.
fn scrub_params(text: &str) -> Cow<'_, str> {
    if !text.contains("://") || !text.contains(['?', '&']) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut changed = false;
    while let Some(at) = rest.find(['?', '&']) {
        let (head, tail) = rest.split_at(at + 1);
        out.push_str(head);
        let name_end = tail.find(['=', '&', '#', ' ']).unwrap_or(tail.len());
        let name = tail.get(..name_end).unwrap_or("");
        if tail.get(name_end..).is_some_and(|t| t.starts_with('='))
            && SENSITIVE_PARAMS.contains(&name.to_ascii_lowercase().as_str())
        {
            let value = tail.get(name_end + 1..).unwrap_or("");
            let value_end = value.find(['&', '#', ' ', '"', '\'']).unwrap_or(value.len());
            out.push_str(name);
            out.push('=');
            out.push_str(REDACTED);
            rest = value.get(value_end..).unwrap_or("");
            changed = true;
        } else {
            rest = tail;
        }
    }
    out.push_str(rest);
    if changed { Cow::Owned(out) } else { Cow::Borrowed(text) }
}

/// UUIDs, dates and timestamps inside a text become placeholders.
pub fn scrub_volatile(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    if bytes.len() < 10 || !bytes.iter().any(u8::is_ascii_digit) {
        return Cow::Borrowed(text);
    }
    let mut out = String::new();
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        let at_boundary = i == 0 || bytes.get(i - 1).is_some_and(|b| !b.is_ascii_alphanumeric());
        let found = if at_boundary {
            uuid_len(bytes, i).map(|n| (n, UUID_MARK)).or_else(|| time_len(bytes, i).map(|n| (n, TIME_MARK)))
        } else {
            None
        };
        match found {
            Some((len, mark)) if bytes.get(i + len).is_none_or(|b| !b.is_ascii_alphanumeric()) => {
                out.push_str(text.get(copied..i).unwrap_or(""));
                out.push_str(mark);
                i += len;
                copied = i;
            }
            _ => i += 1,
        }
    }
    if copied == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(text.get(copied..).unwrap_or(""));
    Cow::Owned(out)
}

fn digits(bytes: &[u8], at: usize, n: usize) -> bool {
    bytes.get(at..at + n).is_some_and(|s| s.iter().all(u8::is_ascii_digit))
}

fn hex(bytes: &[u8], at: usize, n: usize) -> bool {
    bytes.get(at..at + n).is_some_and(|s| s.iter().all(u8::is_ascii_hexdigit))
}

/// Length of a UUID (`8-4-4-4-12` hex digits) at `at`.
fn uuid_len(bytes: &[u8], at: usize) -> Option<usize> {
    let groups = [8, 4, 4, 4, 12];
    let mut i = at;
    for (index, group) in groups.iter().enumerate() {
        if !hex(bytes, i, *group) {
            return None;
        }
        i += group;
        if index + 1 < groups.len() {
            if bytes.get(i) != Some(&b'-') {
                return None;
            }
            i += 1;
        }
    }
    Some(i - at)
}

/// Length of a date (`2026-12-08`), optionally with a time (`T09:30:00.5Z`, `+07:00`), at `at`.
fn time_len(bytes: &[u8], at: usize) -> Option<usize> {
    if !(digits(bytes, at, 4)
        && bytes.get(at + 4) == Some(&b'-')
        && digits(bytes, at + 5, 2)
        && bytes.get(at + 7) == Some(&b'-')
        && digits(bytes, at + 8, 2))
    {
        return None;
    }
    let mut i = at + 10;
    if matches!(bytes.get(i), Some(b'T' | b' '))
        && digits(bytes, i + 1, 2)
        && bytes.get(i + 3) == Some(&b':')
        && digits(bytes, i + 4, 2)
    {
        i += 6;
        if bytes.get(i) == Some(&b':') && digits(bytes, i + 1, 2) {
            i += 3;
            if bytes.get(i) == Some(&b'.') && digits(bytes, i + 1, 1) {
                i += 1;
                while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
            }
        }
        match bytes.get(i) {
            Some(b'Z') => i += 1,
            Some(b'+' | b'-') if digits(bytes, i + 1, 2) => {
                i += 3;
                if bytes.get(i) == Some(&b':') {
                    i += 1;
                }
                if digits(bytes, i, 2) {
                    i += 2;
                }
            }
            _ => {}
        }
    }
    Some(i - at)
}

/// What differs between a recorded input and the one of a call, as lines like
/// `messages.1.content: recorded "a", now "b"`. At most `limit` lines.
pub fn diff(recorded: &Value, actual: &Value, limit: usize) -> Vec<String> {
    let mut lines = Vec::new();
    diff_at(recorded, actual, &mut Vec::new(), limit, &mut lines);
    lines
}

/// The longest part of a value a difference quotes.
const QUOTE_CHARS: usize = 160;

fn quote(value: &Value) -> String {
    let text = value.to_string();
    if text.chars().count() <= QUOTE_CHARS {
        return text;
    }
    let mut cut: String = text.chars().take(QUOTE_CHARS).collect();
    cut.push_str("...");
    cut
}

fn diff_at(recorded: &Value, actual: &Value, path: &mut Vec<String>, limit: usize, lines: &mut Vec<String>) {
    if lines.len() >= limit || recorded == actual {
        return;
    }
    let here = if path.is_empty() { "(input)".to_owned() } else { path.join(".") };
    match (recorded, actual) {
        (Value::Object(a), Value::Object(b)) => {
            for (key, left) in a {
                path.push(key.clone());
                match b.get(key) {
                    Some(right) => diff_at(left, right, path, limit, lines),
                    None if lines.len() < limit => {
                        lines.push(format!("{}: recorded {}, now missing", path.join("."), quote(left)))
                    }
                    None => {}
                }
                path.pop();
            }
            for (key, right) in b {
                if !a.contains_key(key) && lines.len() < limit {
                    path.push(key.clone());
                    lines.push(format!("{}: not recorded, now {}", path.join("."), quote(right)));
                    path.pop();
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for index in 0..a.len().max(b.len()) {
                path.push(index.to_string());
                match (a.get(index), b.get(index)) {
                    (Some(left), Some(right)) => diff_at(left, right, path, limit, lines),
                    (Some(left), None) if lines.len() < limit => {
                        lines.push(format!("{}: recorded {}, now missing", path.join("."), quote(left)));
                    }
                    (None, Some(right)) if lines.len() < limit => {
                        lines.push(format!("{}: not recorded, now {}", path.join("."), quote(right)));
                    }
                    _ => {}
                }
                path.pop();
            }
        }
        _ => lines.push(format!("{here}: recorded {}, now {}", quote(recorded), quote(actual))),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn credentials_are_redacted_by_name_value_and_pattern() {
        let rules =
            Rules::new(&["customer.email".into(), "ssn".into()], &[]).with_secrets(["sk-live-12345678".to_owned()]);
        let input = json!({
            "headers": {"Authorization": "Bearer abc", "X-Api-Key": "k", "Accept": "json"},
            "max_tokens": 10,
            "access_token": "t",
            "customer": {"email": "a@b.c", "name": "Ann"},
            "list": [{"ssn": "1"}],
            "text": "key is sk-live-12345678 ok",
            "url": "https://x.test/p?api_key=abc123&page=2",
            "auth": "Bearer eyJhbGciOi",
        });
        let out = rules.redacted(&input);
        assert_eq!(out["headers"]["Authorization"], REDACTED);
        assert_eq!(out["headers"]["X-Api-Key"], REDACTED);
        assert_eq!(out["headers"]["Accept"], "json");
        assert_eq!(out["max_tokens"], 10, "a field that only mentions tokens stays");
        assert_eq!(out["access_token"], REDACTED);
        assert_eq!(out["customer"]["email"], REDACTED);
        assert_eq!(out["customer"]["name"], "Ann");
        assert_eq!(out["list"][0]["ssn"], REDACTED);
        assert_eq!(out["text"], "key is ****** ok");
        assert_eq!(out["url"], "https://x.test/p?api_key=[redacted]&page=2");
        assert_eq!(out["auth"], "Bearer [redacted]");
        assert!(!out.to_string().contains("abc123"));
        let raw = rules.redacted(&json!({"headers": "Accept: json\nAuthorization: Bearer sk-abcdefgh12345\nX-Api-Key: zzz\n", "prose": "the bearer of bad news, basic idea"}));
        assert_eq!(raw["headers"], "Accept: json\nAuthorization: [redacted]\nX-Api-Key: [redacted]\n");
        assert_eq!(raw["prose"], "the bearer of bad news, basic idea", "ordinary words stay");
        let inline = rules.redacted(&json!("curl -H 'Authorization: Bearer abcdefgh12345678' x"));
        assert!(!inline.to_string().contains("abcdefgh12345678"), "{inline}");
    }

    #[test]
    fn volatile_text_is_normalized_but_changes_are_kept() {
        let rules = Rules::new(&[], &["request_id".into()]);
        let a = json!({"p": "At 2026-12-08T09:30:00Z id 123e4567-e89b-12d3-a456-426614174000 now", "request_id": "x1", "q": "hello"});
        let b = json!({"p": "At 2027-01-02 10:00:01+07:00 id 00000000-0000-4000-8000-000000000001 now", "request_id": "y2", "q": "hello"});
        assert_eq!(rules.canonical(&a), rules.canonical(&b));
        let c = json!({"p": "At 2026-12-08T09:30:00Z id 123e4567-e89b-12d3-a456-426614174000 later", "request_id": "x1", "q": "hello"});
        assert_ne!(rules.key("tool", "t", &a), rules.key("tool", "t", &c), "a changed word is a different call");
        assert_ne!(rules.key("tool", "t", &a), rules.key("tool", "u", &a), "the target is part of the key");
        let d = json!({"msg": "version 12345678-1234 not a date 20261208"});
        assert_eq!(rules.canonical(&d), d);
    }

    #[test]
    fn model_call_ids_are_ignored_and_key_order_does_not_matter() {
        let rules = Rules::new(&[], &[]);
        let a = json!({"messages": [{"role": "assistant", "tool_calls": [{"id": "call_a", "name": "x"}]}, {"role": "tool", "tool_call_id": "call_a", "content": "r"}], "b": 1, "a": 2});
        let b = json!({"a": 2, "b": 1, "messages": [{"role": "assistant", "tool_calls": [{"id": "toolu_9", "name": "x"}]}, {"role": "tool", "tool_call_id": "toolu_9", "content": "r"}]});
        assert_eq!(rules.key("model", "m", &a), rules.key("model", "m", &b));
    }

    #[test]
    fn patterns_match_paths() {
        assert!(Pattern::parse("a.*.c").matches(&["a".into(), "7".into(), "c".into()]));
        assert!(!Pattern::parse("a.c").matches(&["x".into(), "a".into(), "c".into()]));
        assert!(Pattern::parse("**.c").matches(&["x".into(), "a".into(), "c".into()]));
        assert!(Pattern::parse("c").matches(&["x".into(), "c".into()]));
    }

    #[test]
    fn diff_names_the_path_of_each_difference() {
        let a = json!({"messages": [{"content": "one"}, {"content": "two"}], "model": "m"});
        let b = json!({"messages": [{"content": "one"}, {"content": "three"}], "model": "m", "extra": 1});
        let lines = diff(&a, &b, 5);
        assert_eq!(lines, [r#"messages.1.content: recorded "two", now "three""#, "extra: not recorded, now 1"]);
        assert_eq!(diff(&a, &b, 1).len(), 1);
    }
}
