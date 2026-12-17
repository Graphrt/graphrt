//! The operator's admin API (**preview**): read only lists of every account and workspace, for
//! the people who run a hosted server. Off unless `admin.clients` names a client.
//!
//! This is not the per workspace admin of a team's owner. It answers what no member may ask:
//! "which workspaces exist on this server, who owns them, when was an account last seen". A
//! caller is a service of the operator (an internal dashboard), never a browser.
//!
//! **Signed requests.** No bearer token: every request is signed with the client's key (HMAC
//! SHA-256, the key comes from the environment variable `key_env` names, never from the config
//! file) and carries when it was signed and for whom:
//!
//! ```text
//! x-admin-client:     <id of the client in admin.clients>
//! x-admin-timestamp:  <seconds since 1970>          (refused when more than 5 minutes off)
//! x-admin-actor:      <who at the operator asks, an email>
//! x-admin-request-id: <the caller's id of this request>
//! x-admin-reason:     <why, optional for reads; percent encoded UTF-8, signed as sent>
//! x-admin-signature:  hex(HMAC-SHA256(key, message))
//!
//! message = "v1\n" timestamp "\n" METHOD "\n" path-and-query "\n" actor "\n" request-id "\n"
//!           reason "\n" hex(SHA-256(body))
//! ```
//!
//! The actor, the request id and the reason are inside the signature, so what the audit log says
//! is what the client signed. Every call, allowed or refused, is written to the server's audit
//! log (`admin.*`). Answers never hold a token, a key or a secret.

use std::collections::HashMap;

use ring::hmac;
use serde_json::{Value, json};

use super::Server;
use super::accounts::Account;
use super::error::{ServerError, ServerResult};
use super::util::sha256_hex;

/// A signature older or newer than this many seconds is refused.
pub const MAX_SKEW_SECS: u64 = 300;
/// The shortest key, in bytes.
pub const MIN_KEY_BYTES: usize = 32;
/// The largest page of a list.
pub const MAX_PAGE: usize = 200;
const DEFAULT_PAGE: usize = 50;
const SEVEN_DAYS_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const THIRTY_DAYS_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// An admin client and its key.
pub(crate) struct AdminClient {
    pub id: String,
    key: hmac::Key,
}

impl std::fmt::Debug for AdminClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the key.
        write!(formatter, "AdminClient({})", self.id)
    }
}

impl AdminClient {
    /// @throws ServerError::Config - When the key is shorter than [`MIN_KEY_BYTES`].
    pub fn new(id: &str, key: &str) -> ServerResult<Self> {
        let key = key.trim();
        if key.len() < MIN_KEY_BYTES {
            return Err(ServerError::Config(format!(
                "admin.clients.{id}: the key needs at least {MIN_KEY_BYTES} characters"
            )));
        }
        Ok(Self { id: id.to_owned(), key: hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes()) })
    }
}

/// The signed parts of a request, as its headers give them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Signed {
    pub client: String,
    pub timestamp: String,
    pub actor: String,
    pub request_id: String,
    pub reason: String,
    pub signature: String,
}

/// The text a signature covers.
pub fn message(signed: &Signed, method: &str, path_and_query: &str, body: &[u8]) -> String {
    format!(
        "v1\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
        signed.timestamp,
        method,
        path_and_query,
        signed.actor,
        signed.request_id,
        signed.reason,
        sha256_hex(body)
    )
}

/// The signature `key` gives a request (what a client computes).
pub fn sign(key: &str, signed: &Signed, method: &str, path_and_query: &str, body: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key.trim().as_bytes());
    hex(hmac::sign(&key, message(signed, method, path_and_query, body).as_bytes()).as_ref())
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    (0..text.len()).step_by(2).map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok()).collect()
}

fn plain(text: &str, max: usize) -> bool {
    !text.is_empty() && text.len() <= max && text.bytes().all(|b| b.is_ascii_graphic())
}

/// A reason as a person reads it: header values are ASCII, so a client percent encodes the
/// reason (UTF-8) and the audit log keeps the decoded text. The signature covers the header as
/// sent. A broken escape or bytes that are not UTF-8 give the text back unchanged.
pub fn decode_reason(sent: &str) -> String {
    let bytes = sent.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        if byte == b'%' {
            let Some(decoded) = sent.get(at + 1..at + 3).and_then(|hex| u8::from_str_radix(hex, 16).ok()) else {
                return sent.to_owned();
            };
            out.push(decoded);
            at += 3;
        } else {
            out.push(byte);
            at += 1;
        }
    }
    match String::from_utf8(out) {
        Ok(text) if !text.chars().any(char::is_control) => text,
        _ => sent.to_owned(),
    }
}

/// Why a request is not an admin request of a known client.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A header is missing or not usable.
    Malformed(&'static str),
    /// No such client, a wrong signature or a timestamp too far off. One answer for all three,
    /// so a caller learns nothing about which.
    Unauthorized,
}

/// Check a request against the configured clients. `now_secs` is the server's clock.
pub(crate) fn verify<'a>(
    clients: &'a [AdminClient],
    signed: &Signed,
    method: &str,
    path_and_query: &str,
    body: &[u8],
    now_secs: u64,
) -> Result<&'a AdminClient, Refusal> {
    if !plain(&signed.client, 32) {
        return Err(Refusal::Malformed("x-admin-client is missing"));
    }
    if !plain(&signed.request_id, 128) {
        return Err(Refusal::Malformed("x-admin-request-id is 1 to 128 printable characters"));
    }
    let actor_ok = plain(&signed.actor, 200)
        && signed.actor.split_once('@').is_some_and(|(a, b)| !a.is_empty() && b.contains('.'));
    if !actor_ok {
        return Err(Refusal::Malformed("x-admin-actor is the email of who asks"));
    }
    if signed.reason.len() > 1024 || signed.reason.bytes().any(|b| b.is_ascii_control()) {
        return Err(Refusal::Malformed("x-admin-reason is at most 1024 characters"));
    }
    let Ok(timestamp) = signed.timestamp.parse::<u64>() else {
        return Err(Refusal::Malformed("x-admin-timestamp is seconds since 1970"));
    };
    let Some(signature) = unhex(&signed.signature) else {
        return Err(Refusal::Malformed("x-admin-signature is 64 hex digits"));
    };
    // The signature is checked first and in constant time, also for an unknown client, so the
    // answer and its timing do not tell a known id from an unknown one.
    let client = clients.iter().find(|client| client.id == signed.client);
    let spare = hmac::Key::new(hmac::HMAC_SHA256, &[0_u8; MIN_KEY_BYTES]);
    let key = client.map_or(&spare, |client| &client.key);
    let text = message(signed, method, path_and_query, body);
    let good = hmac::verify(key, text.as_bytes(), &signature).is_ok();
    let fresh = now_secs.abs_diff(timestamp) <= MAX_SKEW_SECS;
    match client {
        Some(client) if good && fresh => Ok(client),
        _ => Err(Refusal::Unauthorized),
    }
}

/// `limit` of a list request: 1 to [`MAX_PAGE`], [`DEFAULT_PAGE`] when not given.
pub fn page_size(limit: Option<usize>) -> usize {
    limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE)
}

fn account_json(account: &Account, workspaces: usize) -> Value {
    json!({
        "id": account.id,
        "kind": account.kind,
        "email": account.email,
        "name": account.name,
        "created_ms": account.created_ms,
        "last_seen_ms": account.last_seen_ms,
        "disabled": account.disabled,
        "workspaces": workspaces,
    })
}

impl Server {
    /// Whether the admin API exists on this server.
    pub(crate) fn admin_enabled(&self) -> bool {
        !self.admin_clients.is_empty()
    }

    /// Counts for a dashboard.
    pub(crate) fn admin_stats(&self, now_ms: u64) -> Value {
        let accounts = self.accounts.all();
        let seen_since = |ms: u64| accounts.iter().filter(|a| a.last_seen_ms >= now_ms.saturating_sub(ms)).count();
        let workspaces = self.workspaces.snapshot();
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "as_of_ms": now_ms,
            "accounts": accounts.len(),
            "accounts_disabled": accounts.iter().filter(|a| a.disabled).count(),
            "accounts_new_7d": accounts.iter().filter(|a| a.created_ms >= now_ms.saturating_sub(SEVEN_DAYS_MS)).count(),
            "accounts_active_7d": seen_since(SEVEN_DAYS_MS),
            "accounts_active_30d": seen_since(THIRTY_DAYS_MS),
            "workspaces": workspaces.len(),
            "workspaces_new_7d": workspaces.iter().filter(|w| w.created_ms >= now_ms.saturating_sub(SEVEN_DAYS_MS)).count(),
            "members": workspaces.iter().map(|w| w.members.len()).sum::<usize>(),
            "projects": workspaces.iter().map(|w| w.projects.len()).sum::<usize>(),
        })
    }

    /// A page of accounts in id order, after the id `cursor`.
    pub(crate) fn admin_accounts(&self, cursor: Option<&str>, limit: usize) -> Value {
        let mut memberships: HashMap<String, usize> = HashMap::new();
        for workspace in self.workspaces.snapshot() {
            for account in workspace.members.keys() {
                *memberships.entry(account.clone()).or_default() += 1;
            }
        }
        let mut accounts = self.accounts.all();
        accounts.sort_by(|a, b| a.id.cmp(&b.id));
        let page: Vec<&Account> =
            accounts.iter().filter(|a| cursor.is_none_or(|after| a.id.as_str() > after)).take(limit + 1).collect();
        let more = page.len() > limit;
        let items: Vec<Value> = page
            .iter()
            .take(limit)
            .map(|account| account_json(account, memberships.get(&account.id).copied().unwrap_or(0)))
            .collect();
        let next = if more { page.get(limit.saturating_sub(1)).map(|a| a.id.clone()) } else { None };
        json!({ "items": items, "next_cursor": next })
    }

    fn admin_workspace_json(&self, workspace: &super::workspaces::Workspace, with_members: bool) -> Value {
        let person = |id: &str| {
            self.accounts.get(id).map_or_else(
                || json!({ "id": id }),
                |a| json!({ "id": a.id, "email": a.email, "name": a.name, "disabled": a.disabled }),
            )
        };
        let owners: Vec<Value> = workspace
            .members
            .iter()
            .filter(|(_, member)| member.role == graphrt_console::Role::Owner)
            .map(|(id, _)| person(id))
            .collect();
        let mut out = json!({
            "id": workspace.id,
            "name": workspace.name,
            "created_ms": workspace.created_ms,
            "created_by": workspace.created_by,
            "managed_by": workspace.managed_by,
            "members": workspace.members.len(),
            "projects": workspace.projects.len(),
            "owners": owners,
        });
        if with_members && let Some(fields) = out.as_object_mut() {
            let members: Vec<Value> = workspace
                .members
                .iter()
                .map(|(id, member)| {
                    let mut entry = person(id);
                    if let Some(entry) = entry.as_object_mut() {
                        entry.insert("role".into(), json!(member.role));
                        entry.insert("added_ms".into(), json!(member.added_ms));
                    }
                    entry
                })
                .collect();
            fields.insert("member_list".into(), Value::Array(members));
        }
        out
    }

    /// A page of workspaces in id order, after the id `cursor`.
    pub(crate) fn admin_workspaces(&self, cursor: Option<&str>, limit: usize) -> Value {
        let mut workspaces = self.workspaces.snapshot();
        workspaces.sort_by(|a, b| a.id.cmp(&b.id));
        let page: Vec<&super::workspaces::Workspace> =
            workspaces.iter().filter(|w| cursor.is_none_or(|after| w.id.as_str() > after)).take(limit + 1).collect();
        let more = page.len() > limit;
        let items: Vec<Value> = page.iter().take(limit).map(|w| self.admin_workspace_json(w, false)).collect();
        let next = if more { page.get(limit.saturating_sub(1)).map(|w| w.id.clone()) } else { None };
        json!({ "items": items, "next_cursor": next })
    }

    /// One workspace with its members.
    ///
    /// @throws ServerError::NotFound - When there is no such workspace.
    pub(crate) fn admin_workspace(&self, id: &str) -> ServerResult<Value> {
        let workspace = self.workspaces.get(id).ok_or_else(|| ServerError::NotFound("no such workspace".into()))?;
        Ok(self.admin_workspace_json(&workspace, true))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const KEY: &str = "0123456789abcdef0123456789abcdef-test-key";
    const NOW: u64 = 1_797_500_000;

    fn clients() -> Vec<AdminClient> {
        vec![AdminClient::new("hq", KEY).unwrap()]
    }

    fn request(path: &str) -> Signed {
        let mut signed = Signed {
            client: "hq".into(),
            timestamp: NOW.to_string(),
            actor: "ops@example.com".into(),
            request_id: "req-1".into(),
            reason: String::new(),
            signature: String::new(),
        };
        signed.signature = sign(KEY, &signed, "GET", path, b"");
        signed
    }

    fn check(signed: &Signed, method: &str, path: &str, body: &[u8], now: u64) -> Result<String, Refusal> {
        let clients = clients();
        verify(&clients, signed, method, path, body, now).map(|client| client.id.clone())
    }

    #[test]
    fn a_signed_request_is_accepted_within_five_minutes() {
        let signed = request("/v1/admin/accounts?limit=10");
        assert_eq!(check(&signed, "GET", "/v1/admin/accounts?limit=10", b"", NOW), Ok("hq".into()));
        assert!(check(&signed, "GET", "/v1/admin/accounts?limit=10", b"", NOW + MAX_SKEW_SECS).is_ok());
        assert!(check(&signed, "GET", "/v1/admin/accounts?limit=10", b"", NOW - MAX_SKEW_SECS).is_ok());
        assert_eq!(
            check(&signed, "GET", "/v1/admin/accounts?limit=10", b"", NOW + MAX_SKEW_SECS + 1),
            Err(Refusal::Unauthorized)
        );
        assert_eq!(
            check(&signed, "GET", "/v1/admin/accounts?limit=10", b"", NOW - MAX_SKEW_SECS - 1),
            Err(Refusal::Unauthorized)
        );
    }

    #[test]
    fn anything_changed_after_signing_is_refused() {
        let path = "/v1/admin/workspaces";
        let signed = request(path);
        assert_eq!(check(&signed, "POST", path, b"", NOW), Err(Refusal::Unauthorized), "another method");
        assert_eq!(check(&signed, "GET", "/v1/admin/accounts", b"", NOW), Err(Refusal::Unauthorized), "another path");
        assert_eq!(
            check(&signed, "GET", "/v1/admin/workspaces?limit=200", b"", NOW),
            Err(Refusal::Unauthorized),
            "another query"
        );
        assert_eq!(check(&signed, "GET", path, b"{}", NOW), Err(Refusal::Unauthorized), "another body");
        for change in [
            |s: &mut Signed| s.actor = "someone-else@example.com".into(),
            |s: &mut Signed| s.request_id = "req-2".into(),
            |s: &mut Signed| s.reason = "a reason added later".into(),
            |s: &mut Signed| s.timestamp = (NOW + 1).to_string(),
        ] {
            let mut changed = signed.clone();
            change(&mut changed);
            assert_eq!(check(&changed, "GET", path, b"", NOW), Err(Refusal::Unauthorized));
        }
    }

    #[test]
    fn a_wrong_key_and_an_unknown_client_get_the_same_answer() {
        let path = "/v1/admin/stats";
        let mut wrong_key = request(path);
        wrong_key.signature = sign("another-key-another-key-another-key-0000", &wrong_key, "GET", path, b"");
        assert_eq!(check(&wrong_key, "GET", path, b"", NOW), Err(Refusal::Unauthorized));

        let mut unknown = request(path);
        unknown.client = "someone".into();
        unknown.signature = sign(KEY, &unknown, "GET", path, b"");
        assert_eq!(check(&unknown, "GET", path, b"", NOW), Err(Refusal::Unauthorized));
        // Signed with the all zero key an unknown client is checked against: still refused.
        let zeros = String::from_utf8(vec![0_u8; MIN_KEY_BYTES]).unwrap();
        unknown.signature = sign(&zeros, &unknown, "GET", path, b"");
        assert_eq!(check(&unknown, "GET", path, b"", NOW), Err(Refusal::Unauthorized));
    }

    #[test]
    fn headers_that_are_missing_or_unusable_are_malformed() {
        let path = "/v1/admin/stats";
        let cases: [fn(&mut Signed); 7] = [
            |s| s.client = String::new(),
            |s| s.request_id = String::new(),
            |s| s.actor = "not an email".into(),
            |s| s.actor = String::new(),
            |s| s.timestamp = "yesterday".into(),
            |s| s.signature = "abc".into(),
            |s| s.reason = "line one\nline two".into(),
        ];
        for change in cases {
            let mut signed = request(path);
            change(&mut signed);
            assert!(matches!(check(&signed, "GET", path, b"", NOW), Err(Refusal::Malformed(_))), "{signed:?}");
        }
    }

    #[test]
    fn a_short_key_is_refused_at_start_and_the_key_is_never_printed() {
        assert!(AdminClient::new("hq", "too-short").is_err());
        let text = format!("{:?}", AdminClient::new("hq", KEY).unwrap());
        assert!(!text.contains("0123456789"), "{text}");
    }

    /// Fixed vectors, so a client written in another code base can be checked against the same
    /// numbers (computed independently with Python's `hmac` and `hashlib`).
    #[test]
    fn the_signature_matches_the_published_vectors() {
        let key = "an-admin-key-of-at-least-32-characters-0001";
        let mut signed = Signed {
            client: "ops".into(),
            timestamp: "1797500000".into(),
            actor: "ops@operator.example".into(),
            request_id: "req-1".into(),
            reason: "weekly review".into(),
            signature: String::new(),
        };
        assert_eq!(
            sign(key, &signed, "GET", "/v1/admin/accounts?limit=2", b""),
            "ab88a2a5449470ca37cfe4a35628978033048f70a81babc0daaeafcbceaaff6b"
        );
        signed.request_id = "req-2".into();
        signed.reason = String::new();
        assert_eq!(
            sign(key, &signed, "POST", "/v1/admin/x", br#"{"status":"frozen"}"#),
            "9912240ee709ea6eeeba0fc41e5ee8ceb9b58a0f2c185b0269311f17d3fc6ea1"
        );
    }

    #[test]
    fn reasons_are_decoded_for_the_audit_log() {
        assert_eq!(decode_reason("weekly%20review"), "weekly review");
        assert_eq!(decode_reason("Kompensasi%20gangguan%2C%2016%20Des"), "Kompensasi gangguan, 16 Des");
        assert_eq!(decode_reason("caf%C3%A9"), "café");
        assert_eq!(decode_reason("plain"), "plain");
        // Broken escapes, bytes that are not UTF-8 and a hidden line break stay as sent.
        for odd in ["100%", "%zz", "%ff%fe", "line%0Abreak"] {
            assert_eq!(decode_reason(odd), odd);
        }
    }

    #[test]
    fn page_sizes_stay_in_bounds() {
        assert_eq!(page_size(None), DEFAULT_PAGE);
        assert_eq!(page_size(Some(0)), 1);
        assert_eq!(page_size(Some(10_000)), MAX_PAGE);
    }
}
