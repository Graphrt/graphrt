//! The operator's admin API (**preview**): lists of every account and workspace for the people
//! who run a hosted server, and, for a client with `access: close`, disabling, enabling and
//! deleting accounts. Off unless `admin.clients` names a client.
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

use std::sync::Arc;

use super::Server;
use super::accounts::{Account, AccountKind};
use super::closures::{CLOSURE_PAID_LEFT, CLOSURE_STUCK, Closure, ClosureAction, ClosureState, DeleteCheck, OwnerKind};
use super::config::AdminAccess;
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
    pub access: AdminAccess,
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
    pub fn new(id: &str, key: &str, access: AdminAccess) -> ServerResult<Self> {
        let key = key.trim();
        if key.len() < MIN_KEY_BYTES {
            return Err(ServerError::Config(format!(
                "admin.clients.{id}: the key needs at least {MIN_KEY_BYTES} characters"
            )));
        }
        Ok(Self { id: id.to_owned(), access, key: hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes()) })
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
        "disabled_ms": account.disabled_ms,
        "disabled_reason": account.disabled_reason,
        "workspaces": workspaces,
    })
}

/// What the operator asks of an account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountAction {
    Disable,
    Enable,
    Delete,
}

impl AccountAction {
    /// The word of the route and the audit log.
    pub fn name(self) -> &'static str {
        match self {
            Self::Disable => "disable",
            Self::Enable => "enable",
            Self::Delete => "delete",
        }
    }
}

/// The body of `POST /v1/admin/accounts/{id}/{disable,enable,delete}`.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountActionRequest {
    /// The account's email or name, as the operator typed it: it must match.
    #[serde(default)]
    pub confirm: Option<String>,
    /// Only say what would happen.
    #[serde(default)]
    pub dry_run: bool,
    /// For an account made by an invite: the operator read that a disable cannot be undone
    /// for it (it has no other way to sign in), and goes on.
    #[serde(default)]
    pub final_for_invite_account: bool,
}

/// The body of `POST /v1/admin/closures`: close an owner at billing from this server.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloseOwnerRequest {
    pub owner_kind: OwnerKind,
    /// `acct_...` or `ws_...`, also of an owner this server no longer has.
    pub owner_id: String,
    pub action: ClosureAction,
    /// The workspace's or account's name (or the account's email) while it exists here, else
    /// the owner id again.
    #[serde(default)]
    pub confirm: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

/// Who asks, for the closure and the audit log.
#[derive(Clone, Debug)]
pub(crate) struct Requester {
    /// The admin client.
    pub client: String,
    /// The email of the person the admin client acts for.
    pub actor: String,
    pub reason: String,
    /// Set by a delete that stopped half way: the details of its audit entry, which the route
    /// writes with the caller's request id (outcome `partial`, not a refusal).
    pub partial: std::sync::Arc<std::sync::Mutex<Option<Value>>>,
}

/// Whether `confirm` is the email (any case) or the name of `account`.
fn confirms(account: &Account, confirm: &str) -> bool {
    let confirm = confirm.trim();
    if confirm.is_empty() {
        return false;
    }
    let email = account.email.as_deref().is_some_and(|email| email.trim().eq_ignore_ascii_case(confirm));
    email || account.name.trim() == confirm
}

/// What stays of a deleted account, for the operator to tell the person.
const WHAT_STAYS: &str = "The audit logs of the server and of each workspace keep the account id, email and what it did \
for audit.retention_days (365 days on the hosted server). The version history of each project it edited keeps its \
display name, and so does updated_by of the workspace secrets it set. Workspaces and projects keep the id of who \
created them. The closure record here keeps the account id and the reason (90 days, longer while it failed). Backups \
of data_dir keep the account file for as long as backups are kept (14 days, and 7 days of disk snapshots, on the \
hosted server). The server's log (CloudWatch, 30 days on the hosted server) has account ids in warnings only. Billing \
keeps its ledger.";

/// Why an account made by an invite cannot come back after a disable.
const INVITE_ACCOUNT_WARNING: &str = "This account was made by an invite and signs in with its refresh token only. A \
disable ends every sign in, and after an enable it has no way to sign in again: the person would join with a new \
invite as a new account, and this one keeps its teams and wallet without anyone signing in to it. Send \
final_for_invite_account: true (--final) to disable it anyway.";

/// A closure as the operator reads it, with the paid credit left in the owner's wallets.
pub(crate) fn closure_json(closure: &Closure) -> Value {
    let mut value = serde_json::to_value(closure).unwrap_or(Value::Null);
    if let (Some(answer), Some(fields)) = (&closure.billing, value.as_object_mut()) {
        // At most: billing's refund booking says the real amount, so pay back only what it
        // answers. Null when billing could not tell for a wallet (needs_manual_review).
        fields.insert("paid_credit_at_most_micro".into(), json!(answer.paid_at_most_micro()));
        if answer.known_owner == Some(false) {
            fields.insert(
                "warning".into(),
                json!("billing did not know this owner before: check that the id is the right one"),
            );
        }
    }
    value
}

/// What a disable leaves open in the teams the person alone owns.
const TEAMS_LEFT_OPEN: &str = "These teams have no other owner. Their API keys and wallet stay open at billing: close them with POST /v1/admin/closures (owner_kind team, action disable, which billing can reopen), or remove the team in Studio.";

/// What to do when it is not known whether billing closed an account.
const CHECK_AT_BILLING: &str = "check at billing, and ask billing's operators to reopen it (POST /v1/service/closures/reopen with the ops token, which answers reopened: false when nothing was closed)";

/// The start of the error of a delete that stopped after it changed something.
const DELETE_HALF_DONE: &str = "the delete stopped half way";

/// What billing answered with `409 owner_deleted`.
const BILLING_DELETED: &str = "billing has this owner deleted for good (409 owner_deleted) and cannot reopen it: its \
API keys stay revoked, its stored provider keys are gone and its wallet stays frozen";

/// The note of an enable that cancelled a disable still waiting for billing.
fn enable_note_of_cancel(cancelled: &Closure) -> String {
    if cancelled.maybe_reached_billing {
        format!(
            "the disable was cancelled, but a request for it had already left for billing without a sure answer, so it is not known whether billing closed this account: {CHECK_AT_BILLING}"
        )
    } else {
        "the disable had not reached billing yet and is cancelled: billing closed nothing".to_owned()
    }
}

/// The log line of a closure that failed or still waits, with a fixed word to alarm on.
pub(crate) fn closure_stuck_line(closure: &Closure) -> String {
    let state = match closure.state {
        ClosureState::Failed => "failed",
        _ => "still waiting",
    };
    format!(
        "warning: collab: {CLOSURE_STUCK} {} {:?} {} {:?}: {state} after {} attempts: {}",
        closure.id,
        closure.owner_kind,
        closure.owner_id,
        closure.action,
        closure.attempts,
        closure.last_error.as_deref().unwrap_or("no answer yet")
    )
}

/// `id`: `name` of each workspace, for a message.
fn names_of(list: &[(String, String)]) -> String {
    list.iter().map(|(id, name)| format!("{name} ({id})")).collect::<Vec<_>>().join(", ")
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
            "closures": self.closures.counts(),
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

    /// One account with its workspaces and closures.
    ///
    /// @throws ServerError::NotFound - When there is no such account.
    pub(crate) fn admin_account(&self, id: &str) -> ServerResult<Value> {
        let account = self.accounts.get(id).ok_or_else(|| ServerError::NotFound("no such account".into()))?;
        let workspaces: Vec<Value> = self
            .workspaces
            .of_account(id)
            .iter()
            .map(|(w, role)| json!({ "id": w.id, "name": w.name, "role": role }))
            .collect();
        let mut out = account_json(&account, workspaces.len());
        if let Some(fields) = out.as_object_mut() {
            fields.insert("member_of".into(), Value::Array(workspaces));
            fields.insert("only_owner_of".into(), self.only_owner_json(id));
            fields.insert("sign_ins".into(), json!(self.accounts.sign_ins(id).len()));
            fields.insert("closures".into(), self.closures_of(OwnerKind::Account, id));
        }
        Ok(out)
    }

    fn closures_of(&self, kind: OwnerKind, owner: &str) -> Value {
        Value::Array(
            self.closures
                .list(None)
                .iter()
                .filter(|c| c.owner_kind == kind && c.owner_id == owner)
                .map(closure_json)
                .collect(),
        )
    }

    /// The workspaces `account` alone owns, with what that means for billing.
    fn only_owner_json(&self, account: &str) -> Value {
        Value::Array(
            self.workspaces
                .solely_owned_by(account)
                .into_iter()
                .map(|(id, name)| json!({ "id": id, "name": name }))
                .collect(),
        )
    }

    /// The closures, oldest first, only those in `state` when given, with the counts.
    pub(crate) fn admin_closures(&self, state: Option<ClosureState>) -> Value {
        let items: Vec<Value> = self.closures.list(state).iter().map(closure_json).collect();
        json!({ "billing_configured": self.closures.enabled(), "counts": self.closures.counts(), "items": items })
    }

    /// The billing part of an answer: the closure, or why there is none.
    fn billing_json(&self, closure: Option<&Closure>) -> Value {
        match closure {
            Some(closure) => closure_json(closure),
            None if !self.closures.enabled() => json!({ "state": "not_configured" }),
            None => Value::Null,
        }
    }

    /// Send closure `id` now and wait a little for billing's answer (at most the billing timeout
    /// and two seconds). The send runs on its own task: when the wait ends first, or the caller
    /// goes away, the request still finishes and its answer is kept. It stays waiting when
    /// billing does not answer in time.
    pub(crate) async fn send_closure_now(self: &Arc<Self>, id: &str) -> Option<Closure> {
        let wait = std::time::Duration::from_secs(self.config.billing.timeout_seconds.saturating_add(2));
        let server = Arc::clone(self);
        let owned = id.to_owned();
        let task = tokio::spawn(async move {
            server.closures.send(Some(&owned), false, |closure| server.record_closure(closure)).await;
        });
        let _in_time = tokio::time::timeout(wait, task).await;
        self.closures.get(id)
    }

    /// The daily cleanup of closures (the worker calls this): the newest closure of an account
    /// that is still disabled stays, so an enable can still say what billing did. The account
    /// lookup takes no closures lock, and `prune` runs it with none held.
    pub(crate) fn prune_closures(&self) {
        self.closures.prune(|account| self.accounts.get(account).is_some_and(|a| a.disabled));
    }

    /// Write what billing answered to the server's audit log, and a fixed log line for a
    /// failed closure or one that left paid credit in a wallet.
    pub(crate) fn record_closure(&self, closure: &Closure) {
        use graphrt_console::audit::{Actor, Event};
        let kind = match closure.owner_kind {
            OwnerKind::Account => "account",
            OwnerKind::Team => "team",
        };
        let target = format!("{kind}:{}", closure.owner_id);
        let mut details = json!({
            "closure": closure.id,
            "action": closure.action,
            "state": closure.state,
            "billing_deleted": closure.billing_deleted,
            "attempts": closure.attempts,
        });
        let paid = closure.billing.as_ref().and_then(super::closures::BillingAnswer::paid_at_most_micro);
        let review = closure.billing.as_ref().is_some_and(|a| {
            a.wallets.iter().any(|w| w.remaining_topup_micro.is_none() || w.needs_manual_review.is_some())
        });
        if let (Some(answer), Some(fields)) = (&closure.billing, details.as_object_mut()) {
            fields.insert("revoked_api_keys".into(), json!(answer.revoked_api_keys));
            fields.insert("deleted_provider_keys".into(), json!(answer.deleted_provider_keys));
            fields.insert("paid_credit_at_most_micro".into(), json!(paid));
        }
        if let (Some(why), Some(fields)) = (&closure.last_error, details.as_object_mut()) {
            fields.insert("error".into(), json!(why));
        }
        let event = Event::ok(Actor::system(), "billing.closure").target(target.clone()).details(details);
        self.record(match closure.state {
            ClosureState::Done => event,
            ClosureState::Failed => event.outcome("failed"),
            ClosureState::Pending => event.outcome("pending"),
            ClosureState::Superseded => event.outcome("superseded"),
            ClosureState::Cancelled => event.outcome("cancelled"),
        });
        if closure.state == ClosureState::Failed {
            eprintln!("{}", closure_stuck_line(closure));
        }
        if closure.state == ClosureState::Done && (paid.is_some_and(|paid| paid > 0) || review) {
            let amount = paid.map_or_else(
                || "an amount billing could not tell".to_owned(),
                |p| format!("at most {p} micro credits"),
            );
            eprintln!(
                "warning: collab: {CLOSURE_PAID_LEFT} {} {target}: {amount} of the customer's money is left in its wallets",
                closure.id
            );
        }
    }

    /// Disable, enable or delete account `id` (or, with `dry_run`, say what would happen).
    ///
    /// The account id is in the path and `confirm` must be its email or name, so a mistyped id
    /// does not close someone else. Disabling ends every sign in and closes open sync sessions
    /// at once, and refuses sign in from then on (also through an identity provider, and with an
    /// invite it made). Deleting also removes it from every workspace with the invites it made,
    /// and is refused while it is the only owner of a workspace. Disabling and deleting tell
    /// billing (a closure, sent at once and again until billing answers). Enabling does not
    /// reopen billing.
    ///
    /// @throws ServerError - `NotFound`, `BadRequest` (no reason, `confirm` does not match, an
    ///   invite account without `final_for_invite_account`), `Conflict` (only owner of a
    ///   workspace), `Io`.
    pub(crate) async fn admin_account_action(
        self: &Arc<Self>,
        id: &str,
        action: AccountAction,
        request: &AccountActionRequest,
        by: &Requester,
    ) -> ServerResult<Value> {
        // One change at a time, taken before the account is read (a dry run changes nothing).
        let guard = if request.dry_run { None } else { Some(self.admin_changes.lock().await) };
        let account = self.accounts.get(id).ok_or_else(|| ServerError::NotFound("no such account".into()))?;
        let confirmed = request.confirm.as_deref().is_some_and(|c| confirms(&account, c));
        let solely_owned = self.workspaces.solely_owned_by(id);
        let traces = self.workspaces.traces_of(id);
        let sessions = self.open_sessions(id);
        let sign_ins = self.accounts.sign_ins(id).len();
        let invites: usize = traces.iter().map(|(_, _, invites)| invites).sum();
        let invite_account = account.kind == AccountKind::Invite;
        if request.dry_run {
            let mut would = json!({});
            if let Some(fields) = would.as_object_mut() {
                match action {
                    AccountAction::Disable => {
                        if account.disabled {
                            fields.insert("already_disabled".into(), json!(true));
                        } else {
                            fields.insert("end_sign_ins".into(), json!(sign_ins));
                            fields.insert("close_sessions".into(), json!(sessions));
                            fields.insert("refuse_its_open_invites".into(), json!(invites));
                        }
                        fields.insert("tell_billing".into(), json!(self.disable_needs_closure(&account)));
                        fields.insert("only_owner_of".into(), self.only_owner_json(id));
                        if !solely_owned.is_empty() {
                            fields.insert("teams_left_open".into(), json!(TEAMS_LEFT_OPEN));
                        }
                        if invite_account && !account.disabled {
                            fields.insert("cannot_sign_in_again_after_enable".into(), json!(true));
                            fields.insert("warning".into(), json!(INVITE_ACCOUNT_WARNING));
                        }
                    }
                    AccountAction::Enable if account.disabled => {
                        let waiting = self.closures.latest(OwnerKind::Account, id, ClosureAction::Disable);
                        fields.insert(
                            "cancel_waiting_disable".into(),
                            json!(waiting.as_ref().is_some_and(|c| c.state == ClosureState::Pending)),
                        );
                        if let Some(blocking) = self.closures.peek_delete_before_open(OwnerKind::Account, id) {
                            fields.insert("refused_because_of_delete".into(), closure_json(&blocking));
                        } else {
                            let delete = self.closures.latest(OwnerKind::Account, id, ClosureAction::Delete);
                            fields.insert(
                                "cancel_waiting_delete".into(),
                                json!(delete.as_ref().is_some_and(|c| c.state == ClosureState::Pending)),
                            );
                        }
                        if invite_account {
                            fields.insert("can_sign_in_again".into(), json!(false));
                        }
                    }
                    AccountAction::Delete => {
                        fields.insert("end_sign_ins".into(), json!(sign_ins));
                        fields.insert("close_sessions".into(), json!(sessions));
                        let leave: Vec<Value> = traces
                            .iter()
                            .filter_map(|(ws, role, _)| role.map(|role| json!({ "workspace": ws, "role": role })))
                            .collect();
                        fields.insert("leave_workspaces".into(), Value::Array(leave));
                        fields.insert("remove_invites".into(), json!(invites));
                        fields.insert("tell_billing".into(), json!(self.closures.enabled()));
                        fields.insert("refused_while_only_owner_of".into(), self.only_owner_json(id));
                        fields.insert("what_stays".into(), json!(WHAT_STAYS));
                    }
                    AccountAction::Enable => {
                        fields.insert("nothing".into(), json!(true));
                    }
                }
            }
            return Ok(json!({
                "dry_run": true,
                "action": action.name(),
                "account": account_json(&account, traces.iter().filter(|t| t.1.is_some()).count()),
                "confirm_matches": request.confirm.as_ref().map(|_| confirmed),
                "would": would,
                "billing": { "configured": self.closures.enabled(), "owner_kind": OwnerKind::Account, "owner_id": id },
            }));
        }
        if by.reason.trim().is_empty() {
            return Err(ServerError::BadRequest(
                "say why in x-admin-reason: it goes to billing and the audit log".into(),
            ));
        }
        if !confirmed {
            return Err(ServerError::BadRequest(
                "confirm is not the email or the name of this account: check the account id".into(),
            ));
        }
        match action {
            AccountAction::Disable => {
                if invite_account && !account.disabled && !request.final_for_invite_account {
                    return Err(ServerError::BadRequest(INVITE_ACCOUNT_WARNING.into()));
                }
                self.disable_account(&account, by, sign_ins, invites, guard).await
            }
            AccountAction::Enable => self.enable_account(&account),
            AccountAction::Delete => {
                if !solely_owned.is_empty() {
                    return Err(ServerError::Conflict(format!(
                        "this account is the only owner of {}: make someone else an owner there, or close those teams \
(POST /v1/admin/closures) and delete their workspaces first",
                        names_of(&solely_owned)
                    )));
                }
                self.delete_account(&account, by, sign_ins, guard).await
            }
        }
    }

    /// Whether a disable of `account` sends a closure: billing is configured and the account has
    /// no disable closure that waits or was answered (also an account disabled before billing
    /// was configured, or whose last closure failed or was cancelled).
    fn disable_needs_closure(&self, account: &Account) -> bool {
        if !self.closures.enabled() {
            return false;
        }
        !account.disabled || self.current_disable_closure(account).is_none()
    }

    /// The disable closure that belongs to the account's current disable: one that waits, or
    /// one billing answered (or answered with the owner deleted) that was made for this disable,
    /// not for an earlier one before an enable. A closure is written just before the account
    /// changes, so it may be a little older than `disabled_ms`. An account file of a server
    /// before 2.2 has no `disabled_ms`: then the newest answered one counts.
    fn current_disable_closure(&self, account: &Account) -> Option<Closure> {
        const WRITTEN_BEFORE_MS: u64 = 60 * 1000;
        let latest = self.closures.latest(OwnerKind::Account, &account.id, ClosureAction::Disable)?;
        let answered = latest.state == ClosureState::Done || latest.billing_deleted;
        let of_this_disable =
            account.disabled_ms.is_none_or(|at| latest.created_ms.saturating_add(WRITTEN_BEFORE_MS) >= at);
        (latest.state == ClosureState::Pending || (answered && of_this_disable)).then_some(latest)
    }

    async fn disable_account(
        self: &Arc<Self>,
        account: &Account,
        by: &Requester,
        sign_ins: usize,
        invites: usize,
        guard: Option<tokio::sync::MutexGuard<'_, ()>>,
    ) -> ServerResult<Value> {
        let id = account.id.as_str();
        let only_owner_of = self.only_owner_json(id);
        if account.disabled {
            // A second identical call changes nothing. It sends a closure only when billing has
            // none that waits or was answered (disabled before billing, or the last one failed).
            let closure = if self.disable_needs_closure(account) {
                let kept =
                    self.closures.enqueue(OwnerKind::Account, id, ClosureAction::Disable, &by.reason, &by.actor)?;
                drop(guard);
                match kept {
                    Some(closure) => self.send_closure_now(&closure.id).await,
                    None => None,
                }
            } else {
                self.current_disable_closure(account)
            };
            return Ok(json!({
                "action": "disable",
                "changed": false,
                "account": account_json(account, self.workspaces.of_account(id).len()),
                "only_owner_of": only_owner_of,
                "billing": self.billing_json(closure.as_ref()),
            }));
        }
        // The closure is on disk before the account changes, so billing hears of it even when
        // the server stops right after. When the account cannot be changed, it is taken back.
        let made_here = !self.closures.has_waiting(OwnerKind::Account, id, ClosureAction::Disable);
        let closure = self.closures.enqueue(OwnerKind::Account, id, ClosureAction::Disable, &by.reason, &by.actor)?;
        if let Err(error) = self.accounts.set_disabled_for(id, true, Some(&by.reason)) {
            // Only what this call made is taken back.
            if made_here && let Some(closure) = &closure {
                self.closures.withdraw(&closure.id);
            }
            return Err(error);
        }
        let closed = self.close_sessions_of(id, "this account was disabled");
        drop(guard);
        let closure = match closure {
            Some(closure) => self.send_closure_now(&closure.id).await,
            None => None,
        };
        let after = self.accounts.get(id).unwrap_or_else(|| account.clone());
        let mut answer = json!({
            "action": "disable",
            "changed": true,
            "account": account_json(&after, self.workspaces.of_account(id).len()),
            "sign_ins_ended": sign_ins,
            "sessions_closed": closed,
            "invites_refused": invites,
            "only_owner_of": only_owner_of,
            "billing": self.billing_json(closure.as_ref()),
        });
        if let Some(fields) = answer.as_object_mut() {
            if only_owner_of.as_array().is_some_and(|list| !list.is_empty()) {
                fields.insert("teams_left_open".into(), json!(TEAMS_LEFT_OPEN));
            }
            if account.kind == AccountKind::Invite {
                fields.insert("cannot_sign_in_again_after_enable".into(), json!(true));
            }
        }
        Ok(answer)
    }

    fn enable_account(&self, account: &Account) -> ServerResult<Value> {
        let id = account.id.as_str();
        // A delete closure comes first, checked and cancelled under one lock: billing deletes for
        // good, so an account it deleted, or may have, is not opened here again.
        let mut cancelled_delete = None;
        if account.disabled {
            match self.closures.check_delete_before_open(OwnerKind::Account, id)? {
                DeleteCheck::Clear => {}
                DeleteCheck::Cancelled(closure) => cancelled_delete = Some(closure),
                DeleteCheck::Blocked(closure) => {
                    let why = if closure.billing_deleted || closure.state == ClosureState::Done {
                        BILLING_DELETED
                    } else {
                        "a delete of this account may already have reached billing, which deletes for good and cannot reopen it"
                    };
                    return Err(ServerError::Conflict(format!(
                        "{why} (closure {}): finish the delete (POST /v1/admin/accounts/{id}/delete) instead of an enable",
                        closure.id
                    )));
                }
            }
        }
        // A disable that still waits is cancelled also when the account is not disabled here
        // (its own change failed): it must not close an account that is open.
        let cancelled = self.closures.cancel(OwnerKind::Account, id, ClosureAction::Disable)?;
        if !account.disabled {
            return Ok(json!({
                "action": "enable",
                "changed": false,
                "account": account_json(account, self.workspaces.of_account(id).len()),
                "billing": self.billing_json(
                    cancelled.as_ref().or(self.closures.latest(OwnerKind::Account, id, ClosureAction::Disable).as_ref())
                ),
                "note": cancelled.as_ref().map(enable_note_of_cancel),
            }));
        }
        // Read before the failed closures end below: a failed disable is what the note tells.
        let latest = self.closures.latest(OwnerKind::Account, id, ClosureAction::Disable);
        // Failed closures of the account end too: sent later, they would close an open account.
        let ended_failed = self.closures.cancel_failed(OwnerKind::Account, id)?;
        self.accounts.set_disabled_for(id, false, None)?;
        // An earlier disable billing answered stays closed there until someone reopens it, also
        // when the newest disable never reached billing.
        let earlier = self.closures.latest_done(OwnerKind::Account, id, ClosureAction::Disable).map(|done| {
            format!(
                "billing closed this account at {}: its API keys stay revoked and its wallet frozen. Enabling here \
does not reopen billing: ask billing's operators to reopen it (POST /v1/service/closures/reopen with the ops token) \
unless that was done already (it answers reopened: false when nothing is closed)",
                done.billing.as_ref().map_or("an earlier time", |a| a.closed_at.as_str())
            )
        });
        let note = match (&cancelled, &latest) {
            (_, Some(deleted)) if deleted.billing_deleted => BILLING_DELETED.to_owned(),
            // Not known for the newest disable, and the earlier answered one is said too.
            (Some(cancelled), _) if cancelled.maybe_reached_billing => match &earlier {
                Some(earlier) => format!("{} An earlier disable: {earlier}", enable_note_of_cancel(cancelled)),
                None => enable_note_of_cancel(cancelled),
            },
            _ if earlier.is_some() => earlier.clone().unwrap_or_default(),
            (Some(cancelled), _) => enable_note_of_cancel(cancelled),
            (None, Some(failed)) if failed.state == ClosureState::Failed && !failed.maybe_reached_billing => {
                "billing refused the disable of this account, so it closed nothing".to_owned()
            }
            _ if !self.closures.enabled() => "billing is not configured on this server".to_owned(),
            _ => format!("this server has no record that billing closed this account: {CHECK_AT_BILLING}"),
        };
        let after = self.accounts.get(id).unwrap_or_else(|| account.clone());
        let mut answer = json!({
            "action": "enable",
            "changed": true,
            "account": account_json(&after, self.workspaces.of_account(id).len()),
            "billing": self.billing_json(cancelled.as_ref().or(latest.as_ref())),
            "note": note,
        });
        if let (Some(delete), Some(fields)) = (&cancelled_delete, answer.as_object_mut()) {
            fields.insert("cancelled_delete".into(), closure_json(delete));
        }
        if !ended_failed.is_empty()
            && let Some(fields) = answer.as_object_mut()
        {
            fields.insert("cancelled_failed".into(), Value::Array(ended_failed.iter().map(closure_json).collect()));
        }
        if account.kind == AccountKind::Invite
            && let Some(fields) = answer.as_object_mut()
        {
            fields.insert("can_sign_in_again".into(), json!(false));
            fields.insert("warning".into(), json!(INVITE_ACCOUNT_WARNING));
        }
        Ok(answer)
    }

    async fn delete_account(
        self: &Arc<Self>,
        account: &Account,
        by: &Requester,
        sign_ins: usize,
        guard: Option<tokio::sync::MutexGuard<'_, ()>>,
    ) -> ServerResult<Value> {
        use graphrt_console::audit::{Actor, Event};
        let id = account.id.as_str();
        let before = self.workspaces.traces_of(id);
        // A delete closure that already waits is the one of an earlier, half done delete: this
        // call never takes that one back.
        let made_here = !self.closures.has_waiting(OwnerKind::Account, id, ClosureAction::Delete);
        let closure = self.closures.enqueue(OwnerKind::Account, id, ClosureAction::Delete, &by.reason, &by.actor)?;
        let withdraw_mine = |closure: &Option<Closure>| -> bool {
            match closure {
                Some(closure) if made_here => self.closures.withdraw(&closure.id),
                Some(_) => false,
                None => true,
            }
        };
        // Disabled first, so nothing it does in the meantime adds a membership or a sign in.
        let was_disabled = account.disabled;
        if !was_disabled && let Err(error) = self.accounts.set_disabled_for(id, true, Some(&by.reason)) {
            withdraw_mine(&closure);
            return Err(error);
        }
        let closed = self.close_sessions_of(id, "this account was deleted");
        let admin = Actor { kind: "admin".into(), id: by.client.clone(), email: Some(by.actor.clone()), role: None };
        let record_left = |left: &[(String, Option<graphrt_console::Role>, usize)]| {
            for (workspace, role, invites) in left {
                if role.is_some() {
                    self.membership_changed(workspace, id, None);
                }
                if let Ok(files) = self.workspaces.files(workspace) {
                    files.record(
                        Event::ok(admin.clone(), "member.remove")
                            .target(id.to_owned())
                            .details(json!({ "why": "account deleted by the operator", "invites_removed": invites })),
                    );
                }
            }
        };
        let left = match self.workspaces.remove_account_partly(id) {
            (left, None) => left,
            (left, Some(error)) => {
                if left.is_empty() && self.workspaces.traces_of(id) == before {
                    // Nothing changed in this call, so billing must not close it either: only a
                    // closure this call made is taken back (not one of an earlier half done
                    // delete), and the account opens again only when nothing can reach billing.
                    let withdrawn = withdraw_mine(&closure);
                    if !was_disabled {
                        if withdrawn {
                            self.accounts.set_disabled_for(id, false, None)?;
                            return Err(error);
                        }
                        return Err(ServerError::Conflict(format!(
                            "the delete did not go through ({error}), and a delete closure of this account may already \
have reached billing: the account stays disabled, run the delete again to finish it"
                        )));
                    }
                    return Err(error);
                }
                // Half done: it stays disabled and its closure stays, a second delete finishes it.
                // The teams it left get their entry now, and the server's log its own outcome.
                record_left(&left);
                let names: Vec<&str> = left.iter().map(|(ws, _, _)| ws.as_str()).collect();
                *by.partial.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(json!({
                    "error": error.to_string(),
                    "account_disabled": true,
                    "left_workspaces": names,
                }));
                return Err(ServerError::Conflict(format!(
                    "{DELETE_HALF_DONE} ({error}): the account is disabled and left {}, run the delete again to finish it",
                    if names.is_empty() { "no workspace yet".to_owned() } else { names.join(", ") }
                )));
            }
        };
        self.closures.supersede_waiting_disable(OwnerKind::Account, id);
        record_left(&left);
        self.accounts.delete(id)?;
        // Its own closure still has to go out: one that something ended meanwhile is made again.
        let closure = match closure {
            Some(own) if matches!(self.closures.get(&own.id).map(|c| c.state), Some(ClosureState::Cancelled)) => {
                self.closures.enqueue(OwnerKind::Account, id, ClosureAction::Delete, &by.reason, &by.actor)?
            }
            other => other,
        };
        drop(guard);
        let closure = match closure {
            Some(closure) => self.send_closure_now(&closure.id).await,
            None => None,
        };
        let workspaces: Vec<Value> = left
            .iter()
            .map(|(ws, role, invites)| json!({ "workspace": ws, "role": role, "invites_removed": invites }))
            .collect();
        Ok(json!({
            "action": "delete",
            "changed": true,
            "account": { "id": id, "email": account.email, "name": account.name },
            "sign_ins_ended": sign_ins,
            "sessions_closed": closed,
            "left_workspaces": workspaces,
            "billing": self.billing_json(closure.as_ref()),
            "what_stays": WHAT_STAYS,
        }))
    }

    /// `POST /v1/admin/closures`: close an owner at billing from this server, for a team the
    /// person alone owns (`disable` keeps the workspace and can be reopened at billing), and for
    /// owners removed before billing was configured or while an older version ran (`delete`,
    /// `confirm` is the id again). An owner with a closure of the same action that waits gets
    /// that one back. A failed one is followed by a new one.
    ///
    /// @throws ServerError - `BadRequest` (billing off, no reason, `confirm` does not match, an
    ///   id that is not one), `Conflict` (an account that exists and is not disabled: use its
    ///   own disable).
    pub(crate) async fn admin_close_owner(
        self: &Arc<Self>,
        request: &CloseOwnerRequest,
        by: &Requester,
    ) -> ServerResult<Value> {
        let guard = if request.dry_run { None } else { Some(self.admin_changes.lock().await) };
        let id = request.owner_id.trim();
        let (exists, name_ok) = match request.owner_kind {
            OwnerKind::Account => {
                if !super::util::is_id(id, "acct_") {
                    return Err(ServerError::BadRequest("an account id is acct_ and 24 hex digits".into()));
                }
                match self.accounts.get(id) {
                    Some(account) => {
                        if !account.disabled {
                            return Err(ServerError::Conflict(
                                "this account is open here: disable or delete it with /v1/admin/accounts/{id}/..."
                                    .into(),
                            ));
                        }
                        if request.action == ClosureAction::Delete {
                            return Err(ServerError::Conflict(format!(
                                "this account still exists here: delete it with POST /v1/admin/accounts/{id}/delete, which \
also removes it here"
                            )));
                        }
                        (true, request.confirm.as_deref().is_some_and(|c| confirms(&account, c)))
                    }
                    None => (false, request.confirm.as_deref().map(str::trim) == Some(id)),
                }
            }
            OwnerKind::Team => {
                if !super::util::is_id(id, "ws_") {
                    return Err(ServerError::BadRequest("a team id is ws_ and 24 hex digits".into()));
                }
                match self.workspaces.get(id) {
                    Some(workspace) => (true, request.confirm.as_deref().map(str::trim) == Some(workspace.name.trim())),
                    None => (false, request.confirm.as_deref().map(str::trim) == Some(id)),
                }
            }
        };
        if !exists && request.action == ClosureAction::Disable && request.owner_kind == OwnerKind::Account {
            return Err(ServerError::BadRequest("an account this server no longer has is closed with delete".into()));
        }
        let latest = self.closures.latest(request.owner_kind, id, request.action);
        if request.dry_run {
            return Ok(json!({
                "dry_run": true,
                "owner_kind": request.owner_kind,
                "owner_id": id,
                "action": request.action,
                "exists_here": exists,
                "confirm_matches": request.confirm.as_ref().map(|_| name_ok),
                "billing_configured": self.closures.enabled(),
                "latest": latest.as_ref().map(closure_json),
            }));
        }
        if !self.closures.enabled() {
            return Err(ServerError::BadRequest("billing is not configured on this server".into()));
        }
        if by.reason.trim().is_empty() {
            return Err(ServerError::BadRequest(
                "say why in x-admin-reason: it goes to billing and the audit log".into(),
            ));
        }
        if !name_ok {
            return Err(ServerError::BadRequest(if exists {
                "confirm is not the name of this owner: check the id".to_owned()
            } else {
                "this server does not have this owner: confirm is the owner id again".to_owned()
            }));
        }
        let closure = self.closures.enqueue(request.owner_kind, id, request.action, &by.reason, &by.actor)?;
        drop(guard);
        let closure = match closure {
            Some(closure) => self.send_closure_now(&closure.id).await,
            None => None,
        };
        let mut answer = json!({
            "owner_kind": request.owner_kind,
            "owner_id": id,
            "action": request.action,
            "exists_here": exists,
            "billing": self.billing_json(closure.as_ref()),
        });
        if exists
            && request.owner_kind == OwnerKind::Team
            && let Some(fields) = answer.as_object_mut()
        {
            let note = match closure.as_ref().map(|c| c.state) {
                Some(ClosureState::Done) => {
                    "the workspace stays here: only billing closed the team (its keys and wallet)"
                }
                Some(ClosureState::Failed) => "billing refused it: the team is still open there (see last_error)",
                Some(ClosureState::Superseded) => "billing has this team deleted already",
                _ => "the workspace stays here, and billing has not closed the team yet: the server keeps sending it",
            };
            fields.insert("note".into(), json!(note));
        }
        Ok(answer)
    }

    /// The sync sessions `account` has open now.
    pub(crate) fn open_sessions(&self, account: &str) -> usize {
        self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(account).copied().unwrap_or(0)
    }

    /// Close every sync session of `account` with `reason`.
    ///
    /// @returns The number that were open.
    pub(crate) fn close_sessions_of(&self, account: &str, reason: &str) -> usize {
        let open = self.open_sessions(account);
        for workspace in self.workspaces.ids() {
            for room in self.rooms.of_workspace(&workspace) {
                room.notify(Some(account), &super::room::Outgoing::Close(reason.into()));
            }
        }
        open
    }

    /// Whether an invite made by `created_by` may still be used: not one of an account that is
    /// disabled or gone (the server's own invites, `system`, always may).
    pub(crate) fn invite_maker_may(&self, created_by: &str) -> bool {
        if !created_by.starts_with("acct_") {
            return true;
        }
        self.accounts.get(created_by).is_some_and(|maker| !maker.disabled)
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
        vec![AdminClient::new("hq", KEY, AdminAccess::Read).unwrap()]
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
        assert!(AdminClient::new("hq", "too-short", AdminAccess::Read).is_err());
        let text = format!("{:?}", AdminClient::new("hq", KEY, AdminAccess::Read).unwrap());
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod prune_tests {
    use std::collections::BTreeMap;

    use super::super::accounts::{AccountKind, NewIdentity};
    use super::super::closures::{Closure, ClosureAction, ClosureState, OwnerKind};
    use super::super::util::MS_PER_DAY;
    use super::super::{CollabConfig, Options, Server, ServiceKeys};

    fn open(dir: &std::path::Path) -> std::sync::Arc<Server> {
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
        Server::open_with_keys(options, &ServiceKeys::default()).unwrap()
    }

    fn old_disable(id: &str, owner: &str, age_ms: u64) -> Closure {
        let at = super::super::util::now_ms().saturating_sub(age_ms);
        Closure {
            id: id.into(),
            owner_kind: OwnerKind::Account,
            owner_id: owner.into(),
            action: ClosureAction::Disable,
            state: ClosureState::Done,
            reason: "abuse".into(),
            requested_by: "ops@x.example".into(),
            created_ms: at,
            attempts: 1,
            maybe_reached_billing: true,
            next_attempt_ms: at,
            last_error: None,
            ended_ms: Some(at),
            billing: None,
            billing_deleted: false,
        }
    }

    /// The daily cleanup the worker runs, on a 91 day old answered closure of an account that is
    /// still disabled: it must finish (a lock taken twice would hang it for ever) and keep it.
    #[test]
    fn the_daily_cleanup_finishes_and_keeps_the_closure_of_a_disabled_account() {
        let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-collab-prune").unwrap();
        let identity = |subject: &str| NewIdentity {
            kind: AccountKind::Oidc,
            subject: subject.into(),
            email: None,
            name: subject.into(),
            groups: Vec::new(),
        };
        let (disabled, open_one) = {
            let server = open(&dir);
            let disabled = server.accounts.upsert(identity("a")).unwrap().id;
            let open_one = server.accounts.upsert(identity("b")).unwrap().id;
            server.accounts.set_disabled_for(&disabled, true, Some("abuse")).unwrap();
            (disabled, open_one)
        };
        let folder = dir.join("closures");
        std::fs::create_dir_all(&folder).unwrap();
        for closure in [
            old_disable("clo_000000000000000000000001", &disabled, 91 * MS_PER_DAY),
            old_disable("clo_000000000000000000000002", &open_one, 91 * MS_PER_DAY),
        ] {
            let text = serde_json::to_vec(&closure).unwrap();
            std::fs::write(folder.join(format!("{}.json", closure.id)), text).unwrap();
        }
        let server = open(&dir);
        let (done, finished) = std::sync::mpsc::channel();
        let running = std::sync::Arc::clone(&server);
        std::thread::spawn(move || {
            running.prune_closures();
            let _sent = done.send(());
        });
        finished.recv_timeout(std::time::Duration::from_secs(10)).expect("the cleanup hangs");
        assert!(server.closures.get("clo_000000000000000000000001").is_some(), "the disabled account's stays");
        assert!(server.closures.get("clo_000000000000000000000002").is_none(), "an open account's goes");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
