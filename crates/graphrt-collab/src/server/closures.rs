//! Closures (**preview**): billing is told when an account or a team is closed here.
//!
//! When the operator disables or deletes an account, or a team's workspace is deleted, Graphrt
//! billing has to stop that owner's API keys and delete its stored provider keys
//! (`POST /v1/service/closures`, `billing` in the config). Billing may be down at that moment,
//! so a closure is written to disk first (`data_dir/closures/<id>.json`) and sent from there: at
//! once, then again with a growing pause (30 seconds doubling up to an hour), also after a
//! restart, until billing answers. The call is idempotent per owner at billing, so sending one
//! twice changes nothing.
//!
//! A closure ends in one of these states:
//!
//! | State | Means |
//! | --- | --- |
//! | `pending` | not answered yet, it is sent again |
//! | `done` | billing answered, its answer is kept with the closure |
//! | `failed` | billing refused it for good (`400`, `409`): the operator has to look |
//! | `cancelled` | the account was enabled again before billing answered the disable |
//! | `superseded` | a delete of the same owner replaced a disable that was still waiting |
//!
//! Without `billing.url` (every self hosted server) nothing is written and nothing is sent.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::error::{ServerError, ServerResult};
use super::util::{MS_PER_DAY, ensure_dir, is_id, now_ms, random_id, read_json, write_json};

/// The first pause after a failed send.
const FIRST_RETRY_MS: u64 = 30 * 1000;
/// The longest pause between two sends.
const MAX_RETRY_MS: u64 = 60 * 60 * 1000;
/// Closures that ended (`done`, `cancelled`, `superseded`) are kept this long, for the operator.
const KEEP_ENDED_MS: u64 = 90 * MS_PER_DAY;
/// The longest reason billing takes, in bytes.
const MAX_REASON_BYTES: usize = 256;
/// The longest `requested_by` billing takes, in bytes.
const MAX_REQUESTED_BY_BYTES: usize = 200;
/// The longest error kept with a closure, in characters.
const MAX_ERROR_CHARS: usize = 300;

/// Whose closure it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerKind {
    /// An account (`acct_...`): its personal keys and wallet at billing.
    Account,
    /// A team, the workspace (`ws_...`): the team's keys and wallet at billing.
    Team,
}

/// What billing is asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClosureAction {
    Disable,
    Delete,
}

/// Where a closure is (see the module documentation).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClosureState {
    Pending,
    Done,
    Failed,
    Cancelled,
    Superseded,
}

/// One wallet of the owner as billing left it: frozen, with what is left in it (micro credits).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalletAfter {
    pub id: String,
    pub status: String,
    /// Paid credit left: what may have to be given back.
    #[serde(default)]
    pub remaining_topup_micro: i64,
    #[serde(default)]
    pub remaining_grant_micro: i64,
    #[serde(default)]
    pub remaining_trial_micro: i64,
    #[serde(default)]
    pub held_micro: i64,
}

/// Team keys the closed account made that stay live (an account closure closes only the
/// personal side): the team's owner should be told to replace them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamKeys {
    pub team_id: String,
    pub live_keys: u64,
}

/// Billing's answer to a closure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingAnswer {
    /// When billing closed the owner (its time, as it sent it).
    pub closed_at: String,
    pub revoked_api_keys: u64,
    pub deleted_provider_keys: u64,
    #[serde(default)]
    pub wallets: Vec<WalletAfter>,
    #[serde(default)]
    pub untouched_team_keys: Vec<TeamKeys>,
}

/// What billing echoes of the request, checked against the closure.
#[derive(Debug, Deserialize)]
struct Echo {
    #[serde(default)]
    owner_kind: Option<OwnerKind>,
    #[serde(default)]
    owner_id: Option<String>,
    #[serde(default)]
    action: Option<ClosureAction>,
    #[serde(flatten)]
    answer: BillingAnswer,
}

/// One closure, as it is kept on disk and shown to the operator.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Closure {
    pub id: String,
    pub owner_kind: OwnerKind,
    /// The id billing keeps for this owner: the account id, or the workspace id of a team.
    pub owner_id: String,
    pub action: ClosureAction,
    pub state: ClosureState,
    pub reason: String,
    pub requested_by: String,
    pub created_ms: u64,
    #[serde(default)]
    pub attempts: u32,
    /// When it is sent again (`pending` only).
    #[serde(default)]
    pub next_attempt_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// When it left `pending`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing: Option<BillingAnswer>,
}

/// The body billing takes (unknown fields are refused there, so exactly these).
#[derive(Serialize)]
struct Request<'a> {
    owner_kind: OwnerKind,
    owner_id: &'a str,
    action: ClosureAction,
    reason: &'a str,
    requested_by: &'a str,
}

/// How one send ended.
enum Sent {
    Answered(BillingAnswer),
    /// Billing refused it for good: do not send it again.
    Refused(String),
    /// Try again later.
    Retry(String),
}

/// Billing's closures endpoint and the token for it.
pub(crate) struct BillingClient {
    endpoint: String,
    token: String,
    http: reqwest::Client,
}

impl std::fmt::Debug for BillingClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the token.
        write!(formatter, "BillingClient({})", self.endpoint)
    }
}

impl BillingClient {
    /// @throws ServerError::Config - When the token is empty or the HTTP client cannot be built.
    pub(crate) fn new(url: &str, token: &str, timeout_secs: u64) -> ServerResult<Self> {
        let token = token.trim();
        if token.is_empty() {
            return Err(ServerError::Config("billing: the service token is empty".into()));
        }
        let timeout = Duration::from_secs(timeout_secs.max(1));
        let http = graphrt_util::client::ClientOptions::new()
            .connect_timeout(timeout)
            .timeout(timeout)
            .no_redirects()
            .user_agent(concat!("graphrt-collab/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| ServerError::Config(format!("billing: {}", error.message())))?;
        Ok(Self {
            endpoint: format!("{}/v1/service/closures", url.trim().trim_end_matches('/')),
            token: token.to_owned(),
            http,
        })
    }

    async fn send(&self, closure: &Closure) -> Sent {
        let body = Request {
            owner_kind: closure.owner_kind,
            owner_id: &closure.owner_id,
            action: closure.action,
            reason: &closure.reason,
            requested_by: &closure.requested_by,
        };
        let response = match self
            .http
            .post(&self.endpoint)
            .bearer_auth(&self.token)
            .header("idempotency-key", &closure.id)
            .json(&body)
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => return Sent::Retry(format!("billing could not be reached: {}", error.without_url())),
        };
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        if (200..300).contains(&status) {
            return match serde_json::from_str::<Echo>(&text) {
                Ok(echo) if echo.matches(closure) => Sent::Answered(echo.answer),
                Ok(_) => Sent::Retry("billing answered for another owner or action".into()),
                Err(error) => Sent::Retry(format!("billing's answer is not understood: {error}")),
            };
        }
        let why = error_of(&text).map_or_else(|| format!("billing answered {status}"), |why| format!("{status} {why}"));
        // 400 and 409 do not get better by sending the same again (the contract with billing).
        if status == 400 || status == 409 { Sent::Refused(why) } else { Sent::Retry(why) }
    }
}

impl Echo {
    fn matches(&self, closure: &Closure) -> bool {
        self.owner_kind.is_none_or(|kind| kind == closure.owner_kind)
            && self.owner_id.as_deref().is_none_or(|id| id == closure.owner_id)
            && self.action.is_none_or(|action| action == closure.action)
    }
}

/// `code: message` of billing's error body, when it has one.
fn error_of(text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let error = value.get("error")?;
    let code = error.get("code").and_then(|c| c.as_str()).or_else(|| error.as_str())?;
    let message = error.get("message").and_then(|m| m.as_str()).unwrap_or_default();
    let line = if message.is_empty() { code.to_owned() } else { format!("{code}: {message}") };
    Some(line.chars().take(MAX_ERROR_CHARS).collect())
}

/// `text` cut to at most `max` bytes on a character boundary, `fallback` when empty.
fn clip(text: &str, max: usize, fallback: &str) -> String {
    let text = text.trim();
    let text = if text.is_empty() { fallback } else { text };
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or_default().to_owned()
}

/// The pause after the `attempts`th failed send.
pub(crate) fn retry_after_ms(attempts: u32) -> u64 {
    let doublings = attempts.saturating_sub(1).min(16);
    FIRST_RETRY_MS.saturating_mul(1 << doublings).min(MAX_RETRY_MS)
}

/// Every closure, in memory and on disk.
#[derive(Debug)]
pub struct Closures {
    dir: PathBuf,
    billing: Option<BillingClient>,
    inner: Mutex<BTreeMap<String, Closure>>,
    /// One send pass at a time (the worker and a request that sends at once).
    sending: tokio::sync::Mutex<()>,
}

/// What one send pass did to one closure.
#[derive(Debug)]
pub(crate) struct Outcome {
    pub closure: Closure,
}

impl Closures {
    /// The closures in `data_dir/closures` (the folder is made with the first closure).
    ///
    /// @throws ServerError::Io - When a closure file cannot be read.
    pub(crate) fn open(data_dir: &Path, billing: Option<BillingClient>) -> ServerResult<Self> {
        let dir = data_dir.join("closures");
        let mut inner = BTreeMap::new();
        match std::fs::read_dir(&dir) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("json") {
                        continue;
                    }
                    if let Some(closure) = read_json::<Closure>(&path)? {
                        inner.insert(closure.id.clone(), closure);
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(ServerError::Io(format!("cannot read {}: {error}", dir.display()))),
        }
        Ok(Self { dir, billing, inner: Mutex::new(inner), sending: tokio::sync::Mutex::new(()) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Closure>> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn save(&self, closure: &Closure) -> ServerResult<()> {
        ensure_dir(&self.dir)?;
        write_json(&self.dir.join(format!("{}.json", closure.id)), closure)
    }

    /// Whether billing is configured (closures are kept and sent).
    pub(crate) fn enabled(&self) -> bool {
        self.billing.is_some()
    }

    /// Closure `id`.
    pub(crate) fn get(&self, id: &str) -> Option<Closure> {
        self.lock().get(id).cloned()
    }

    /// Every closure, oldest first, only those in `state` when given.
    pub(crate) fn list(&self, state: Option<ClosureState>) -> Vec<Closure> {
        let mut list: Vec<Closure> =
            self.lock().values().filter(|c| state.is_none_or(|wanted| c.state == wanted)).cloned().collect();
        list.sort_by(|a, b| a.created_ms.cmp(&b.created_ms).then_with(|| a.id.cmp(&b.id)));
        list
    }

    /// The newest closure of an owner for `action`, in any state.
    pub(crate) fn latest(&self, kind: OwnerKind, owner: &str, action: ClosureAction) -> Option<Closure> {
        self.lock()
            .values()
            .filter(|c| c.owner_kind == kind && c.owner_id == owner && c.action == action)
            .max_by(|a, b| a.created_ms.cmp(&b.created_ms).then_with(|| a.id.cmp(&b.id)))
            .cloned()
    }

    /// Keep a closure for billing, written to disk before it returns. A closure of the same
    /// owner and action that is still waiting is given back instead of a second one. A delete
    /// replaces a disable of the same owner that is still waiting (`superseded`).
    ///
    /// @returns The closure, `None` when billing is not configured.
    /// @throws ServerError::Io - When it cannot be written (nothing was kept).
    pub(crate) fn enqueue(
        &self,
        kind: OwnerKind,
        owner: &str,
        action: ClosureAction,
        reason: &str,
        requested_by: &str,
    ) -> ServerResult<Option<Closure>> {
        if self.billing.is_none() {
            return Ok(None);
        }
        let mut inner = self.lock();
        let waiting = |c: &&Closure| c.owner_kind == kind && c.owner_id == owner && c.state == ClosureState::Pending;
        if let Some(existing) = inner.values().filter(waiting).find(|c| c.action == action) {
            return Ok(Some(existing.clone()));
        }
        let now = now_ms();
        let closure = Closure {
            id: random_id("clo_")?,
            owner_kind: kind,
            owner_id: owner.to_owned(),
            action,
            state: ClosureState::Pending,
            reason: clip(reason, MAX_REASON_BYTES, "closed by the operator"),
            requested_by: clip(requested_by, MAX_REQUESTED_BY_BYTES, "collab"),
            created_ms: now,
            attempts: 0,
            next_attempt_ms: now,
            last_error: None,
            ended_ms: None,
            billing: None,
        };
        self.save(&closure)?;
        inner.insert(closure.id.clone(), closure.clone());
        if action == ClosureAction::Delete {
            let replaced: Vec<String> = inner
                .values()
                .filter(waiting)
                .filter(|c| c.action == ClosureAction::Disable)
                .map(|c| c.id.clone())
                .collect();
            for id in replaced {
                if let Some(old) = inner.get_mut(&id) {
                    old.state = ClosureState::Superseded;
                    old.ended_ms = Some(now);
                    let snapshot = old.clone();
                    if let Err(error) = self.save(&snapshot) {
                        // Still pending on disk: it is sent once more after a restart, which billing allows.
                        eprintln!("warning: collab: closure {id}: {error}");
                    }
                }
            }
        }
        Ok(Some(closure))
    }

    /// Cancel a closure of an owner and action that has not been answered yet (an account
    /// enabled again before billing heard of its disable).
    ///
    /// @returns The cancelled closure, `None` when none was waiting.
    pub(crate) fn cancel(&self, kind: OwnerKind, owner: &str, action: ClosureAction) -> ServerResult<Option<Closure>> {
        let mut inner = self.lock();
        let Some(closure) = inner.values_mut().find(|c| {
            c.owner_kind == kind && c.owner_id == owner && c.action == action && c.state == ClosureState::Pending
        }) else {
            return Ok(None);
        };
        let mut changed = closure.clone();
        changed.state = ClosureState::Cancelled;
        changed.ended_ms = Some(now_ms());
        self.save(&changed)?;
        *closure = changed.clone();
        Ok(Some(changed))
    }

    /// Send closures that are waiting: those due now, every waiting one with `all`, or only
    /// closure `only`. Each answer is written to disk before the next is sent.
    pub(crate) async fn send(&self, only: Option<&str>, all: bool) -> Vec<Outcome> {
        let Some(billing) = &self.billing else { return Vec::new() };
        let _one_pass = self.sending.lock().await;
        let now = now_ms();
        let due: Vec<Closure> = self
            .lock()
            .values()
            .filter(|c| c.state == ClosureState::Pending)
            .filter(|c| only.is_none_or(|id| c.id == id))
            .filter(|c| all || only.is_some() || c.next_attempt_ms <= now)
            .cloned()
            .collect();
        let mut outcomes = Vec::new();
        for closure in due {
            let sent = billing.send(&closure).await;
            let mut inner = self.lock();
            let Some(current) = inner.get_mut(&closure.id) else { continue };
            let mut changed = current.clone();
            let now = now_ms();
            changed.attempts = changed.attempts.saturating_add(1);
            match sent {
                Sent::Answered(answer) => {
                    // Also when it was cancelled meanwhile: billing closed the owner, which is what to show.
                    changed.state = ClosureState::Done;
                    changed.ended_ms = Some(now);
                    changed.last_error = None;
                    changed.billing = Some(answer);
                }
                Sent::Refused(why) => {
                    changed.state = ClosureState::Failed;
                    changed.ended_ms = Some(now);
                    changed.last_error = Some(why);
                }
                Sent::Retry(why) => {
                    if changed.state == ClosureState::Pending {
                        changed.next_attempt_ms = now.saturating_add(retry_after_ms(changed.attempts));
                    }
                    changed.last_error = Some(why.chars().take(MAX_ERROR_CHARS).collect());
                }
            }
            if let Err(error) = self.save(&changed) {
                // Kept in memory and sent again; after a restart billing gets it again, which it allows.
                eprintln!("warning: collab: closure {}: {error}", changed.id);
            }
            *current = changed.clone();
            outcomes.push(Outcome { closure: changed });
        }
        outcomes
    }

    /// Forget closures that ended more than [`KEEP_ENDED_MS`] ago (`failed` ones stay).
    pub(crate) fn prune(&self) {
        let cutoff = now_ms().saturating_sub(KEEP_ENDED_MS);
        let mut inner = self.lock();
        let old: Vec<String> = inner
            .values()
            .filter(|c| matches!(c.state, ClosureState::Done | ClosureState::Cancelled | ClosureState::Superseded))
            .filter(|c| c.ended_ms.is_some_and(|ended| ended < cutoff))
            .map(|c| c.id.clone())
            .collect();
        for id in old {
            if !is_id(&id, "clo_") {
                continue;
            }
            let path = self.dir.join(format!("{id}.json"));
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    inner.remove(&id);
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    inner.remove(&id);
                }
                Err(error) => eprintln!("warning: collab: cannot remove {}: {error}", path.display()),
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_pause_grows_to_an_hour() {
        assert_eq!(retry_after_ms(1), 30_000);
        assert_eq!(retry_after_ms(2), 60_000);
        assert_eq!(retry_after_ms(3), 120_000);
        assert_eq!(retry_after_ms(8), MAX_RETRY_MS);
        assert_eq!(retry_after_ms(u32::MAX), MAX_RETRY_MS);
    }

    #[test]
    fn texts_are_cut_on_a_character_boundary() {
        assert_eq!(clip("  ", 10, "fallback"), "fallback");
        assert_eq!(clip("abc", 2, ""), "ab");
        // "é" is two bytes: cut before it, never through it.
        assert_eq!(clip("aé", 2, ""), "a");
        assert_eq!(clip(&"x".repeat(300), MAX_REASON_BYTES, "").len(), MAX_REASON_BYTES);
    }

    #[test]
    fn errors_of_billing_are_read() {
        assert_eq!(
            error_of(r#"{"error":{"code":"owner_deleted","message":"deleted"}}"#).as_deref(),
            Some("owner_deleted: deleted")
        );
        assert_eq!(error_of(r#"{"error":"insufficient_scope"}"#).as_deref(), Some("insufficient_scope"));
        assert_eq!(error_of("<html>"), None);
    }

    #[test]
    fn without_billing_nothing_is_kept() {
        let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-collab-closures").unwrap();
        let closures = Closures::open(&dir, None).unwrap();
        assert!(!closures.enabled());
        let kept = closures.enqueue(OwnerKind::Account, "acct_1", ClosureAction::Disable, "r", "ops@x.example");
        assert!(kept.unwrap().is_none());
        assert!(!dir.join("closures").exists(), "no folder without billing");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_delete_replaces_a_waiting_disable_and_the_same_closure_is_given_back() {
        let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-collab-closures").unwrap();
        let billing = BillingClient::new("http://127.0.0.1:9", "token", 1).unwrap();
        let closures = Closures::open(&dir, Some(billing)).unwrap();
        let disable = closures
            .enqueue(OwnerKind::Account, "acct_1", ClosureAction::Disable, "r", "ops@x.example")
            .unwrap()
            .unwrap();
        let again = closures
            .enqueue(OwnerKind::Account, "acct_1", ClosureAction::Disable, "other", "ops@x.example")
            .unwrap()
            .unwrap();
        assert_eq!(again.id, disable.id);
        let delete = closures
            .enqueue(OwnerKind::Account, "acct_1", ClosureAction::Delete, "r", "ops@x.example")
            .unwrap()
            .unwrap();
        assert_ne!(delete.id, disable.id);
        assert_eq!(closures.get(&disable.id).unwrap().state, ClosureState::Superseded);
        // Kept on disk: a new process reads the same.
        let reopened = Closures::open(&dir, None).unwrap();
        assert_eq!(reopened.list(Some(ClosureState::Pending)).len(), 1);
        assert_eq!(reopened.get(&disable.id).unwrap().state, ClosureState::Superseded);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_token_is_never_printed() {
        let billing = BillingClient::new("https://billing.example.com/", "very-secret-token", 5).unwrap();
        let text = format!("{billing:?}");
        assert!(!text.contains("very-secret"), "{text}");
        assert!(text.contains("https://billing.example.com/v1/service/closures"), "{text}");
        assert!(BillingClient::new("https://billing.example.com", "  ", 5).is_err());
    }
}
