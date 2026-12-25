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
//! | `failed` (again) | an operator can put a failed closure back to `pending` (retry with its id) |
//! | `done` | billing answered, its answer is kept with the closure |
//! | `failed` | billing refused it for good (`400`, `409`): the operator has to look |
//! | `cancelled` | the account was enabled again before billing answered the disable |
//! | `superseded` | a delete of the same owner replaced a disable that was still waiting |
//!
//! Before each request the closure is marked `maybe_reached_billing` on disk: once a request
//! has left, nobody here can tell for sure that billing did not act on it (a timeout, a cut
//! connection, a server stop). Only a definite answer of billing itself (its JSON error) keeps
//! the mark off. So a cancel can say "billing closed nothing" only when the mark is off.
//!
//! What is kept is bounded: ended team closures 7 days, ended account closures 90 days (the
//! newest closure of an account that is still disabled stays), and at most
//! [`MAX_ENDED`] ended closures in all. Pending and failed ones stay until they end.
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
/// Closures of accounts that ended (`done`, `cancelled`, `superseded`) are kept this long.
const KEEP_ENDED_MS: u64 = 90 * MS_PER_DAY;
/// Closures of teams that ended are kept this long (billing keeps the lasting record).
const KEEP_ENDED_TEAM_MS: u64 = 7 * MS_PER_DAY;
/// At most this many ended closures are kept, the oldest go first.
pub const MAX_ENDED: usize = 5_000;
/// A closure still waiting this long after it was made counts as stuck (an alarm can follow it).
pub const STUCK_AFTER_MS: u64 = 15 * 60 * 1000;
/// A stuck closure is written to the log at most this often.
const STUCK_LOG_EVERY_MS: u64 = 60 * 60 * 1000;
/// The fixed word of the log line of a stuck or failed closure. Log shipping can alarm on it.
pub(crate) const CLOSURE_STUCK: &str = "collab_closure_stuck";
/// The fixed word of the log line of a closure that left paid credit in a wallet.
pub(crate) const CLOSURE_PAID_LEFT: &str = "collab_closure_paid_credit_left";
/// The pause after a 429, when billing or the edge does not say how long.
const RATE_LIMIT_PAUSE_MS: u64 = 60 * 1000;
/// Billing's error codes that mean a closure is refused for good.
const FINAL_CODES: &[&str] = &["invalid_request", "invalid_body", "owner_deleted"];
/// The longest reason billing takes, in bytes.
const MAX_REASON_BYTES: usize = 256;
/// The longest `requested_by` billing takes, in bytes.
const MAX_REQUESTED_BY_BYTES: usize = 200;
/// The longest error kept with a closure, in characters.
const MAX_ERROR_CHARS: usize = 300;

/// Whose closure it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerKind {
    /// An account (`acct_...`): its personal keys and wallet at billing.
    Account,
    /// A team, the workspace (`ws_...`): the team's keys and wallet at billing.
    Team,
}

/// What billing is asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
    /// The customer's own money left (top ups and paid transfers in), at most what may have to be
    /// given back: billing's refund booking says the real amount. `None` when billing cannot
    /// tell (see `needs_manual_review`).
    #[serde(default)]
    pub remaining_topup_micro: Option<i64>,
    #[serde(default)]
    pub remaining_grant_micro: i64,
    #[serde(default)]
    pub remaining_trial_micro: i64,
    #[serde(default)]
    pub held_micro: i64,
    /// Why billing could not tell the paid amount, absent when it could.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_manual_review: Option<String>,
    /// Fields billing added that this version does not know (shown to the operator as sent).
    #[serde(flatten, default)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Team keys the closed account made that stay live (an account closure closes only the
/// personal side): the team's owner should be told to replace them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamKeys {
    pub team_id: String,
    pub live_keys: u64,
    #[serde(flatten, default)]
    pub extra: serde_json::Map<String, serde_json::Value>,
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
    /// Whether billing knew this owner before the first closure (a wallet, a key, a provider key
    /// or settings). `false` most likely means a wrong id. `None` from an older billing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_owner: Option<bool>,
    /// Fields billing added that this version does not know (for example a flag for an owner
    /// billing did not know, or a review state of the paid amount), kept and shown as sent.
    #[serde(flatten, default)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl BillingAnswer {
    /// The customer's money left in all wallets, at most: `None` when billing could not tell
    /// for a wallet (it then says why in `needs_manual_review`).
    pub fn paid_at_most_micro(&self) -> Option<i64> {
        self.wallets.iter().try_fold(0_i64, |sum, w| w.remaining_topup_micro.map(|paid| sum.saturating_add(paid)))
    }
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
    /// A request for it left this server and billing may have acted on it (set before the
    /// request, kept unless billing answered with its own error).
    #[serde(default)]
    pub maybe_reached_billing: bool,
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
    /// Billing answered `409 owner_deleted`: it has this owner deleted for good, so this
    /// closure had nothing left to do (it ends `superseded`, with no alarm).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub billing_deleted: bool,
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
    /// Billing refused it for good (its own error body): do not send it again.
    Refused {
        why: String,
        code: String,
    },
    /// Too many calls (429, of billing or the edge in front): billing did nothing. The pass
    /// stops and the rest waits `after_ms`, without counting as an attempt.
    RateLimited {
        why: String,
        after_ms: u64,
    },
    /// Try again later. `definite`: billing itself answered with an error, so it did nothing.
    Retry {
        why: String,
        definite: bool,
    },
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
            Err(error) => {
                return Sent::Retry {
                    why: format!("billing could not be reached: {}", error.without_url()),
                    definite: false,
                };
            }
        };
        let status = response.status().as_u16();
        if status == 429 {
            let after_secs = response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(RATE_LIMIT_PAUSE_MS / 1000)
                .clamp(1, 600);
            return Sent::RateLimited {
                why: "429 too many calls, sent again shortly".into(),
                after_ms: after_secs * 1000,
            };
        }
        let text = response.text().await.unwrap_or_default();
        if (200..300).contains(&status) {
            return match serde_json::from_str::<Echo>(&text) {
                Ok(echo) if echo.matches(closure) => Sent::Answered(echo.answer),
                Ok(_) => Sent::Retry { why: "billing answered for another owner or action".into(), definite: false },
                Err(error) => {
                    Sent::Retry { why: format!("billing's answer is not understood: {error}"), definite: false }
                }
            };
        }
        // Only billing's own JSON error is billing's answer: a proxy or the edge in between
        // (an HTML 400 of a refused client certificate, a 502) says nothing about the closure.
        let Some((code, line)) = error_of(&text) else {
            return Sent::Retry { why: format!("billing answered {status} without its error body"), definite: false };
        };
        let why = format!("{status} {line}");
        // 400 and 409 do not get better by sending the same again (the contract with billing).
        if (status == 400 || status == 409) && FINAL_CODES.contains(&code.as_str()) {
            Sent::Refused { why, code }
        } else {
            // Billing refused it (401, 403, another 4xx) or failed (5xx): a 4xx means it did nothing.
            Sent::Retry { why, definite: (400..500).contains(&status) }
        }
    }
}

impl Echo {
    fn matches(&self, closure: &Closure) -> bool {
        self.owner_kind.is_none_or(|kind| kind == closure.owner_kind)
            && self.owner_id.as_deref().is_none_or(|id| id == closure.owner_id)
            && self.action.is_none_or(|action| action == closure.action)
    }
}

/// The code and `code: message` of billing's error body, when it has one.
fn error_of(text: &str) -> Option<(String, String)> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let error = value.get("error")?;
    let code = error.get("code").and_then(|c| c.as_str()).or_else(|| error.as_str())?;
    if code.is_empty() {
        return None;
    }
    let message = error.get("message").and_then(|m| m.as_str()).unwrap_or_default();
    let line = if message.is_empty() { code.to_owned() } else { format!("{code}: {message}") };
    Some((code.to_owned(), line.chars().take(MAX_ERROR_CHARS).collect()))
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
    /// When each stuck closure was last written to the log.
    logged: Mutex<std::collections::HashMap<String, u64>>,
}

/// How many closures wait, failed, or are stuck (waiting longer than [`STUCK_AFTER_MS`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub pending: usize,
    pub failed: usize,
    pub stuck: usize,
    /// The oldest waiting or failed closure, when there is one.
    pub oldest_open_ms: Option<u64>,
}

/// What a delete closure means for opening its owner again.
#[derive(Debug)]
pub(crate) enum DeleteCheck {
    /// No delete closure stands in the way.
    Clear,
    /// A delete that surely never left was cancelled.
    Cancelled(Closure),
    /// Billing deleted the owner, or may have: it cannot be opened again here.
    Blocked(Closure),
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
        Ok(Self {
            dir,
            billing,
            inner: Mutex::new(inner),
            sending: tokio::sync::Mutex::new(()),
            logged: Mutex::new(std::collections::HashMap::new()),
        })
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
    /// owner and action that is still waiting is given back instead of a second one.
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
        let waiting = |c: &&Closure| {
            c.owner_kind == kind && c.owner_id == owner && c.state == ClosureState::Pending && c.action == action
        };
        if let Some(existing) = inner.values().find(waiting) {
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
            maybe_reached_billing: false,
            next_attempt_ms: now,
            last_error: None,
            ended_ms: None,
            billing: None,
            billing_deleted: false,
        };
        self.save(&closure)?;
        inner.insert(closure.id.clone(), closure.clone());
        Ok(Some(closure))
    }

    /// A delete of an owner went through: a disable of it that still waits, or failed, is not
    /// needed any more (`superseded`). Called after the delete changed things here, never before.
    pub(crate) fn supersede_waiting_disable(&self, kind: OwnerKind, owner: &str) {
        let mut inner = self.lock();
        let now = now_ms();
        for old in inner.values_mut().filter(|c| {
            c.owner_kind == kind
                && c.owner_id == owner
                && c.action == ClosureAction::Disable
                && matches!(c.state, ClosureState::Pending | ClosureState::Failed)
        }) {
            let mut changed = old.clone();
            changed.state = ClosureState::Superseded;
            changed.ended_ms = Some(now);
            match self.save(&changed) {
                Ok(()) => *old = changed,
                // Still pending: it is sent once more, which billing allows.
                Err(error) => eprintln!("warning: collab: closure {}: {error}", old.id),
            }
        }
    }

    /// Take back a closure that must not be sent because the change it belongs to did not
    /// happen here. Removing the file needs no free space, so this works on a full disk.
    ///
    /// @returns Whether it was taken back (`false`: it may have reached billing, it stays).
    pub(crate) fn withdraw(&self, id: &str) -> bool {
        let mut inner = self.lock();
        let taken = inner.get(id).is_some_and(|c| c.state == ClosureState::Pending && !c.maybe_reached_billing);
        if taken {
            inner.remove(id);
            if is_id(id, "clo_") {
                let path = self.dir.join(format!("{id}.json"));
                if let Err(error) = std::fs::remove_file(&path)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    eprintln!("warning: collab: cannot remove {}: {error}", path.display());
                }
            }
        }
        taken
    }

    /// Whether a closure of the owner and action waits now.
    pub(crate) fn has_waiting(&self, kind: OwnerKind, owner: &str, action: ClosureAction) -> bool {
        self.lock().values().any(|c| {
            c.owner_kind == kind && c.owner_id == owner && c.action == action && c.state == ClosureState::Pending
        })
    }

    /// The newest closure of an owner and action that billing answered (`done`).
    pub(crate) fn latest_done(&self, kind: OwnerKind, owner: &str, action: ClosureAction) -> Option<Closure> {
        self.lock()
            .values()
            .filter(|c| c.owner_kind == kind && c.owner_id == owner && c.action == action)
            .filter(|c| c.state == ClosureState::Done)
            .max_by(|a, b| a.created_ms.cmp(&b.created_ms).then_with(|| a.id.cmp(&b.id)))
            .cloned()
    }

    /// End the `failed` closures of an owner as `cancelled` (an account opened again: they
    /// must not be sent later, and their hourly alarm stops).
    ///
    /// @returns The closures that were ended.
    /// @throws ServerError::Io - When one cannot be written (those before it are ended).
    pub(crate) fn cancel_failed(&self, kind: OwnerKind, owner: &str) -> ServerResult<Vec<Closure>> {
        let mut inner = self.lock();
        let now = now_ms();
        let mut ended = Vec::new();
        for closure in inner
            .values_mut()
            .filter(|c| c.owner_kind == kind && c.owner_id == owner && c.state == ClosureState::Failed)
        {
            let mut changed = closure.clone();
            changed.state = ClosureState::Cancelled;
            changed.ended_ms = Some(now);
            self.save(&changed)?;
            *closure = changed.clone();
            ended.push(changed);
        }
        Ok(ended)
    }

    /// Put a `failed` closure back to `pending`, to be sent again (an operator's retry by id).
    ///
    /// @returns Whether it was failed.
    /// @throws ServerError::Io - When it cannot be written.
    pub(crate) fn requeue_failed(&self, id: &str) -> ServerResult<bool> {
        let mut inner = self.lock();
        let Some(closure) = inner.get_mut(id).filter(|c| c.state == ClosureState::Failed) else { return Ok(false) };
        let mut changed = closure.clone();
        changed.state = ClosureState::Pending;
        changed.ended_ms = None;
        changed.next_attempt_ms = now_ms();
        self.save(&changed)?;
        *closure = changed;
        Ok(true)
    }

    /// Counts for the operator and an alarm.
    pub(crate) fn counts(&self) -> Counts {
        let now = now_ms();
        let inner = self.lock();
        let mut counts = Counts::default();
        for closure in inner.values() {
            match closure.state {
                ClosureState::Pending => {
                    counts.pending += 1;
                    if now.saturating_sub(closure.created_ms) >= STUCK_AFTER_MS {
                        counts.stuck += 1;
                    }
                }
                ClosureState::Failed => counts.failed += 1,
                _ => continue,
            }
            counts.oldest_open_ms =
                Some(counts.oldest_open_ms.map_or(closure.created_ms, |oldest| oldest.min(closure.created_ms)));
        }
        counts
    }

    /// Failed closures, and those waiting longer than [`STUCK_AFTER_MS`], that were not written
    /// to the log within the last hour (they are marked as written now).
    pub(crate) fn due_for_log(&self) -> Vec<Closure> {
        let now = now_ms();
        let open: Vec<Closure> = self
            .lock()
            .values()
            .filter(|c| {
                c.state == ClosureState::Failed
                    || (c.state == ClosureState::Pending && now.saturating_sub(c.created_ms) >= STUCK_AFTER_MS)
            })
            .cloned()
            .collect();
        let mut logged = self.logged.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        logged.retain(|id, _| open.iter().any(|c| &c.id == id));
        open.into_iter()
            .filter(|c| {
                let due = logged.get(&c.id).is_none_or(|at| now.saturating_sub(*at) >= STUCK_LOG_EVERY_MS);
                if due {
                    logged.insert(c.id.clone(), now);
                }
                due
            })
            .collect()
    }

    /// Before an owner is opened again: look at its delete closures, under one lock with the
    /// cancel (the worker may send one at any moment). One that waits and surely never left is
    /// cancelled. One that billing answered, has deleted for good, or that may have reached it
    /// blocks the opening.
    pub(crate) fn check_delete_before_open(&self, kind: OwnerKind, owner: &str) -> ServerResult<DeleteCheck> {
        let mut inner = self.lock();
        let mine = |c: &Closure| c.owner_kind == kind && c.owner_id == owner;
        if let Some(blocking) = inner.values().find(|c| {
            mine(c)
                && (c.billing_deleted
                    || (c.action == ClosureAction::Delete
                        && (c.state == ClosureState::Done
                            || (c.state == ClosureState::Pending && c.maybe_reached_billing))))
        }) {
            return Ok(DeleteCheck::Blocked(blocking.clone()));
        }
        let Some(waiting) = inner.values_mut().find(|c| {
            mine(c) && c.action == ClosureAction::Delete && c.state == ClosureState::Pending && !c.maybe_reached_billing
        }) else {
            return Ok(DeleteCheck::Clear);
        };
        let mut changed = waiting.clone();
        changed.state = ClosureState::Cancelled;
        changed.ended_ms = Some(now_ms());
        self.save(&changed)?;
        *waiting = changed.clone();
        Ok(DeleteCheck::Cancelled(changed))
    }

    /// What [`Closures::check_delete_before_open`] would answer, without changing anything.
    pub(crate) fn peek_delete_before_open(&self, kind: OwnerKind, owner: &str) -> Option<Closure> {
        self.lock()
            .values()
            .find(|c| {
                c.owner_kind == kind
                    && c.owner_id == owner
                    && (c.billing_deleted
                        || (c.action == ClosureAction::Delete
                            && (c.state == ClosureState::Done
                                || (c.state == ClosureState::Pending && c.maybe_reached_billing))))
            })
            .cloned()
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
    /// closure `only`. Each closure is read again right before its request, and skipped when it
    /// is not waiting any more (cancelled meanwhile). It is marked on disk as maybe reached
    /// before the request leaves, and each answer is written before the next request.
    /// `on_answer` runs right after each answer is saved, with no lock held (the audit entry, so
    /// it is written also when the pass is cut off later). A 429 ends the pass: the closures
    /// left wait a minute (or what billing says), and it does not count as an attempt.
    pub(crate) async fn send(&self, only: Option<&str>, all: bool, on_answer: impl Fn(&Closure)) -> Vec<Outcome> {
        let Some(billing) = &self.billing else { return Vec::new() };
        let _one_pass = self.sending.lock().await;
        let now = now_ms();
        let due: Vec<String> = self
            .lock()
            .values()
            .filter(|c| c.state == ClosureState::Pending)
            .filter(|c| only.is_none_or(|id| c.id == id))
            .filter(|c| all || only.is_some() || c.next_attempt_ms <= now)
            .map(|c| c.id.clone())
            .collect();
        let mut outcomes = Vec::new();
        for (at, id) in due.iter().enumerate() {
            // Read again under the lock: a cancel may have come while an earlier one was sent.
            let (closure, reached_before) = {
                let mut inner = self.lock();
                let Some(current) = inner.get_mut(id).filter(|c| c.state == ClosureState::Pending) else { continue };
                let reached_before = current.maybe_reached_billing;
                let mut marked = current.clone();
                marked.maybe_reached_billing = true;
                if let Err(error) = self.save(&marked) {
                    // Not sent: without the mark on disk a cancel could not tell the truth later.
                    eprintln!("warning: collab: closure {id} is not sent now: {error}");
                    continue;
                }
                *current = marked.clone();
                (marked, reached_before)
            };
            let sent = billing.send(&closure).await;
            let mut paused_ms = None;
            let changed = {
                let mut inner = self.lock();
                let Some(current) = inner.get_mut(id) else { continue };
                let mut changed = current.clone();
                let now = now_ms();
                match sent {
                    Sent::Answered(answer) => {
                        changed.attempts = changed.attempts.saturating_add(1);
                        // Also when it was cancelled meanwhile: billing closed the owner, which is what to show.
                        changed.state = ClosureState::Done;
                        changed.ended_ms = Some(now);
                        changed.last_error = None;
                        changed.billing = Some(answer);
                    }
                    Sent::Refused { why, code } => {
                        changed.attempts = changed.attempts.saturating_add(1);
                        changed.last_error = Some(why);
                        if code == "owner_deleted" {
                            // Billing has the owner deleted for good: nothing is left to do,
                            // and it is not a failure to alarm on.
                            changed.billing_deleted = true;
                            if changed.state == ClosureState::Pending {
                                changed.state = match changed.action {
                                    ClosureAction::Delete => ClosureState::Done,
                                    ClosureAction::Disable => ClosureState::Superseded,
                                };
                                changed.ended_ms = Some(now);
                            }
                        } else {
                            if changed.state == ClosureState::Pending {
                                changed.state = ClosureState::Failed;
                                changed.ended_ms = Some(now);
                            }
                            changed.maybe_reached_billing = reached_before;
                        }
                    }
                    Sent::RateLimited { why, after_ms } => {
                        // Billing did nothing: no attempt, the mark goes back as it was.
                        changed.maybe_reached_billing = reached_before;
                        changed.next_attempt_ms = now.saturating_add(after_ms);
                        changed.last_error = Some(why);
                        paused_ms = Some(after_ms);
                    }
                    Sent::Retry { why, definite } => {
                        changed.attempts = changed.attempts.saturating_add(1);
                        if changed.state == ClosureState::Pending {
                            changed.next_attempt_ms = now.saturating_add(retry_after_ms(changed.attempts));
                        }
                        if definite {
                            changed.maybe_reached_billing = reached_before;
                        }
                        changed.last_error = Some(why.chars().take(MAX_ERROR_CHARS).collect());
                    }
                }
                if let Err(error) = self.save(&changed) {
                    // Kept in memory and sent again; after a restart billing gets it again, which it allows.
                    eprintln!("warning: collab: closure {}: {error}", changed.id);
                }
                *current = changed.clone();
                if let Some(after_ms) = paused_ms {
                    // The rest of this pass waits too, else it only meets the same limit.
                    let until = now.saturating_add(after_ms);
                    for rest in due.iter().skip(at + 1) {
                        if let Some(waiting) = inner.get_mut(rest).filter(|c| c.state == ClosureState::Pending) {
                            waiting.next_attempt_ms = waiting.next_attempt_ms.max(until);
                        }
                    }
                }
                changed
            };
            if paused_ms.is_none() {
                on_answer(&changed);
            }
            outcomes.push(Outcome { closure: changed });
            if paused_ms.is_some() {
                break;
            }
        }
        outcomes
    }

    /// Forget closures that ended long enough ago (`failed` and `pending` ones stay): team
    /// closures after [`KEEP_ENDED_TEAM_MS`], account closures after [`KEEP_ENDED_MS`] (the newest
    /// closure of an account for which `is_disabled` answers true stays), and the oldest ended
    /// ones beyond [`MAX_ENDED`].
    ///
    /// `is_disabled` gets an account id and runs with no lock of this type held, so it may look
    /// anything up (it must not need a closure itself to answer).
    pub(crate) fn prune(&self, is_disabled: impl Fn(&str) -> bool) {
        let now = now_ms();
        // 1. Under the lock: what is old, and the newest closure per owner and action.
        let (old, newest_old_of_account): (Vec<String>, Vec<(String, String)>) = {
            let inner = self.lock();
            let mut newest: std::collections::HashMap<(OwnerKind, &str, ClosureAction), &Closure> =
                std::collections::HashMap::new();
            for closure in inner.values() {
                let key = (closure.owner_kind, closure.owner_id.as_str(), closure.action);
                let newer = newest
                    .get(&key)
                    .is_none_or(|seen| (closure.created_ms, closure.id.as_str()) > (seen.created_ms, seen.id.as_str()));
                if newer {
                    newest.insert(key, closure);
                }
            }
            let mut ended: Vec<&Closure> = inner
                .values()
                .filter(|c| matches!(c.state, ClosureState::Done | ClosureState::Cancelled | ClosureState::Superseded))
                .collect();
            ended.sort_by(|a, b| b.ended_ms.cmp(&a.ended_ms).then_with(|| b.id.cmp(&a.id)));
            let mut old = Vec::new();
            let mut ask = Vec::new();
            for (at, closure) in ended.iter().enumerate() {
                let age = now.saturating_sub(closure.ended_ms.unwrap_or(closure.created_ms));
                let limit = match closure.owner_kind {
                    OwnerKind::Team => KEEP_ENDED_TEAM_MS,
                    OwnerKind::Account => KEEP_ENDED_MS,
                };
                if at >= MAX_ENDED {
                    old.push(closure.id.clone());
                } else if age > limit {
                    let is_newest = newest
                        .get(&(closure.owner_kind, closure.owner_id.as_str(), closure.action))
                        .is_some_and(|n| n.id == closure.id);
                    if closure.owner_kind == OwnerKind::Account && is_newest {
                        ask.push((closure.id.clone(), closure.owner_id.clone()));
                    } else {
                        old.push(closure.id.clone());
                    }
                }
            }
            (old, ask)
        };
        // 2. With no lock held: which of those accounts are still disabled.
        let mut old = old;
        for (id, owner) in newest_old_of_account {
            if !is_disabled(&owner) {
                old.push(id);
            }
        }
        // 3. Under the lock again: remove what is still ended.
        let mut inner = self.lock();
        for id in old {
            if !is_id(&id, "clo_")
                || !inner.get(&id).is_some_and(|c| {
                    matches!(c.state, ClosureState::Done | ClosureState::Cancelled | ClosureState::Superseded)
                })
            {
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
            error_of(r#"{"error":{"code":"owner_deleted","message":"deleted"}}"#),
            Some(("owner_deleted".into(), "owner_deleted: deleted".into()))
        );
        assert_eq!(error_of(r#"{"error":"insufficient_scope"}"#).map(|e| e.0).as_deref(), Some("insufficient_scope"));
        assert_eq!(error_of("<html>400 Bad Request</html>"), None);
        assert_eq!(error_of(r#"{"error":{"code":""}}"#), None);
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
    fn a_finished_delete_replaces_a_waiting_disable_and_the_same_closure_is_given_back() {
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
        assert_eq!(closures.get(&disable.id).unwrap().state, ClosureState::Pending, "not before the delete happened");
        closures.supersede_waiting_disable(OwnerKind::Account, "acct_1");
        assert_eq!(closures.get(&disable.id).unwrap().state, ClosureState::Superseded);
        // Kept on disk: a new process reads the same.
        let reopened = Closures::open(&dir, None).unwrap();
        assert_eq!(reopened.list(Some(ClosureState::Pending)).len(), 1);
        assert_eq!(reopened.get(&disable.id).unwrap().state, ClosureState::Superseded);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn closure(id: &str, kind: OwnerKind, state: ClosureState, age_ms: u64) -> Closure {
        let at = now_ms().saturating_sub(age_ms);
        Closure {
            id: id.into(),
            owner_kind: kind,
            owner_id: if kind == OwnerKind::Team { "ws_1".into() } else { "acct_1".into() },
            action: ClosureAction::Delete,
            state,
            reason: "r".into(),
            requested_by: "ops@x.example".into(),
            created_ms: at,
            attempts: 1,
            maybe_reached_billing: true,
            next_attempt_ms: at,
            last_error: Some("503".into()),
            ended_ms: (state != ClosureState::Pending && state != ClosureState::Failed).then_some(at),
            billing: None,
            billing_deleted: false,
        }
    }

    fn closures_with(list: &[Closure]) -> (PathBuf, Closures) {
        let dir = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-collab-closures").unwrap();
        std::fs::create_dir_all(dir.join("closures")).unwrap();
        for c in list {
            write_json(&dir.join("closures").join(format!("{}.json", c.id)), c).unwrap();
        }
        let billing = BillingClient::new("http://127.0.0.1:9", "token", 1).unwrap();
        let closures = Closures::open(&dir, Some(billing)).unwrap();
        (dir, closures)
    }

    #[test]
    fn stuck_and_failed_closures_are_counted_and_logged_once_an_hour() {
        let (dir, closures) = closures_with(&[
            closure("clo_000000000000000000000001", OwnerKind::Team, ClosureState::Pending, STUCK_AFTER_MS + 1000),
            closure("clo_000000000000000000000002", OwnerKind::Team, ClosureState::Pending, 1000),
            closure("clo_000000000000000000000003", OwnerKind::Account, ClosureState::Failed, 1000),
        ]);
        let counts = closures.counts();
        assert_eq!((counts.pending, counts.failed, counts.stuck), (2, 1, 1));
        let logged: Vec<String> = closures.due_for_log().into_iter().map(|c| c.id).collect();
        assert_eq!(logged, ["clo_000000000000000000000001", "clo_000000000000000000000003"]);
        assert!(closures.due_for_log().is_empty(), "not again within the hour");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ended_closures_are_bounded() {
        let mut list = vec![
            closure("clo_000000000000000000000001", OwnerKind::Team, ClosureState::Done, 8 * MS_PER_DAY),
            closure("clo_000000000000000000000002", OwnerKind::Account, ClosureState::Done, 8 * MS_PER_DAY),
            closure("clo_000000000000000000000003", OwnerKind::Account, ClosureState::Done, 91 * MS_PER_DAY),
            closure("clo_000000000000000000000004", OwnerKind::Account, ClosureState::Failed, 400 * MS_PER_DAY),
        ];
        // The newest (only) closure of acct_5, which is still disabled: it stays. Closure 3 is
        // an older one of acct_1 (2 is newer), so it goes even though acct_1 is disabled too.
        let mut of_disabled =
            closure("clo_000000000000000000000005", OwnerKind::Account, ClosureState::Done, 91 * MS_PER_DAY);
        of_disabled.owner_id = "acct_5".into();
        list.push(of_disabled);
        let (dir, closures) = closures_with(&list);
        closures.prune(|account| account == "acct_5" || account == "acct_1");
        let left: Vec<String> = closures.list(None).into_iter().map(|c| c.id).collect();
        assert!(!left.contains(&"clo_000000000000000000000001".to_owned()), "team: 7 days");
        assert!(left.contains(&"clo_000000000000000000000002".to_owned()), "account: 90 days");
        assert!(!left.contains(&"clo_000000000000000000000003".to_owned()));
        assert!(left.contains(&"clo_000000000000000000000004".to_owned()), "failed stays");
        assert!(left.contains(&"clo_000000000000000000000005".to_owned()), "kept when asked");
        assert!(!dir.join("closures").join("clo_000000000000000000000001.json").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_withdrawn_closure_leaves_nothing_unless_it_may_have_reached_billing() {
        let mut fresh = closure("clo_000000000000000000000001", OwnerKind::Account, ClosureState::Pending, 0);
        fresh.maybe_reached_billing = false;
        let sent = closure("clo_000000000000000000000002", OwnerKind::Account, ClosureState::Pending, 0);
        let (dir, closures) = closures_with(&[fresh, sent]);
        closures.withdraw("clo_000000000000000000000001");
        closures.withdraw("clo_000000000000000000000002");
        assert!(closures.get("clo_000000000000000000000001").is_none());
        assert!(!dir.join("closures").join("clo_000000000000000000000001.json").exists());
        assert!(closures.get("clo_000000000000000000000002").is_some(), "billing may have it: it stays");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_delete_that_never_left_is_cancelled_before_an_open_and_one_that_may_have_blocks_it() {
        let mut unsent = closure("clo_000000000000000000000001", OwnerKind::Account, ClosureState::Pending, 0);
        unsent.maybe_reached_billing = false;
        let (dir, closures) = closures_with(&[unsent]);
        assert!(matches!(
            closures.check_delete_before_open(OwnerKind::Account, "acct_1").unwrap(),
            DeleteCheck::Cancelled(_)
        ));
        assert_eq!(closures.get("clo_000000000000000000000001").unwrap().state, ClosureState::Cancelled);
        assert!(matches!(closures.check_delete_before_open(OwnerKind::Account, "acct_1").unwrap(), DeleteCheck::Clear));
        std::fs::remove_dir_all(&dir).unwrap();

        for state in [ClosureState::Pending, ClosureState::Done] {
            let sent = closure("clo_000000000000000000000002", OwnerKind::Account, state, 0);
            let (dir, closures) = closures_with(&[sent]);
            assert!(closures.peek_delete_before_open(OwnerKind::Account, "acct_1").is_some());
            assert!(matches!(
                closures.check_delete_before_open(OwnerKind::Account, "acct_1").unwrap(),
                DeleteCheck::Blocked(_)
            ));
            assert_eq!(closures.get("clo_000000000000000000000002").unwrap().state, state, "nothing changed");
            std::fs::remove_dir_all(&dir).unwrap();
        }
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
