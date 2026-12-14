//! The token and cost budget of a run, and the checkpoints of running nodes.
//!
//! A run's budget ([`RunBudget`]) is one pair of counters shared by every
//! frame and every child run. Model nodes that track their turns
//! ([`crate::node::Node::tracks_turns`]) charge it after each model response
//! ([`crate::node::NodeContext::charge`]), with its cost, so an agent loop is
//! bounded per turn and a failed call is paid for too. The engine charges
//! every other node the tokens it reports when it completes. The counters and
//! the limits are in the snapshot and go on after resume.
//!
//! Model calls in parallel (the items of a parallel `iteration`, the branches
//! of a fan-out) each hold what they may cost while they run
//! ([`RunBudget::try_hold`]): a call whose estimate does not fit next to the
//! calls in flight waits for them ([`RunBudget::released`]) instead of being
//! made against a budget they are about to spend. A call alone always runs, so
//! the run passes its limit by at most one call, as a sequential run does.
//!
//! A checkpoint ([`NodeProgress`]) is the progress a running node keeps for
//! its next attempt: a retry after an error or a timeout gets it, and so does
//! the attempt that runs after the run was preempted and resumed.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::event::Usage;
use crate::node::NodeError;

/// A run's budget as its snapshot keeps it: what was charged, and the limits
/// the run started with (a request may have set lower ones than the engine's,
/// and a resumed run keeps them).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BudgetState {
    pub tokens: u64,
    /// In millionths of the price unit of the providers file.
    pub cost_micros: u64,
    pub max_total_tokens: Option<u64>,
    pub max_cost_micros: Option<u64>,
}

// Through `serde_json::Value`, whose code every build has already: a derive
// would add a decoder per input type to every binary that reads snapshots.
impl Serialize for BudgetState {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut json = serde_json::Map::new();
        json.insert("tokens".into(), self.tokens.into());
        json.insert("cost_micros".into(), self.cost_micros.into());
        if let Some(max) = self.max_total_tokens {
            json.insert("max_total_tokens".into(), max.into());
        }
        if let Some(max) = self.max_cost_micros {
            json.insert("max_cost_micros".into(), max.into());
        }
        serde_json::Value::Object(json).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for BudgetState {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let json = serde_json::Value::deserialize(deserializer)?;
        let number = |key: &str| -> Result<Option<u64>, D::Error> {
            match json.get(key) {
                None | Some(serde_json::Value::Null) => Ok(None),
                Some(value) => value
                    .as_u64()
                    .map(Some)
                    .ok_or_else(|| serde::de::Error::custom(format!("budget `{key}` must be a non-negative integer"))),
            }
        };
        if !json.is_object() {
            return Err(serde::de::Error::custom("budget must be an object"));
        }
        Ok(Self {
            tokens: number("tokens")?.unwrap_or(0),
            cost_micros: number("cost_micros")?.unwrap_or(0),
            max_total_tokens: number("max_total_tokens")?,
            max_cost_micros: number("max_cost_micros")?,
        })
    }
}

impl BudgetState {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// What one model call may cost at most: its estimated input and the output
/// it may produce, in tokens and at its price.
#[cfg(feature = "parallel-budget")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallEstimate {
    pub tokens: u64,
    /// In millionths of the price unit of the providers file.
    pub cost_micros: u64,
}

#[cfg(feature = "parallel-budget")]
impl CallEstimate {
    fn max(self, other: Self) -> Self {
        Self { tokens: self.tokens.max(other.tokens), cost_micros: self.cost_micros.max(other.cost_micros) }
    }
}

/// The calls in flight and what they hold of the budget.
#[cfg(feature = "parallel-budget")]
#[derive(Debug, Default)]
struct Holds {
    held: CallEstimate,
    calls: u64,
    /// The dearest call of the run so far, what any next call is assumed to
    /// cost at least (an estimate misses what a model bills for an image).
    dearest: CallEstimate,
    /// Changes when a call ends, for [`RunBudget::released`].
    version: u64,
    wakers: Vec<std::task::Waker>,
}

/// The budget of one run: limits, and what was charged against them.
pub struct RunBudget {
    max_tokens: Option<u64>,
    max_cost_micros: Option<u64>,
    tokens: AtomicU64,
    cost_micros: AtomicU64,
    /// Called once with the reason when a charge passes a limit (the engine
    /// stops the run there, as at the step limit).
    on_exceeded: Box<dyn Fn(String) + Send + Sync>,
    exceeded: std::sync::atomic::AtomicBool,
    #[cfg(feature = "parallel-budget")]
    holds: Mutex<Holds>,
}

impl std::fmt::Debug for RunBudget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunBudget")
            .field("max_tokens", &self.max_tokens)
            .field("max_cost_micros", &self.max_cost_micros)
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

impl RunBudget {
    pub(crate) fn new(
        max_tokens: Option<u64>,
        max_cost_micros: Option<u64>,
        used: (u64, u64),
        on_exceeded: Box<dyn Fn(String) + Send + Sync>,
    ) -> Self {
        Self {
            max_tokens,
            max_cost_micros,
            tokens: AtomicU64::new(used.0),
            cost_micros: AtomicU64::new(used.1),
            on_exceeded,
            exceeded: std::sync::atomic::AtomicBool::new(false),
            #[cfg(feature = "parallel-budget")]
            holds: Mutex::new(Holds::default()),
        }
    }

    /// A budget without limits that only counts, for node unit tests.
    pub fn unlimited() -> Self {
        Self::new(None, None, (0, 0), Box::new(|_| {}))
    }

    /// A budget with limits whose excess is only reported, for node unit tests.
    pub fn limited(max_tokens: Option<u64>, max_cost_micros: Option<u64>) -> Self {
        Self::new(max_tokens, max_cost_micros, (0, 0), Box::new(|_| {}))
    }

    /// Add `usage` (its total tokens) and `cost_micros`.
    ///
    /// @throws NodeError - `limit_exceeded` (fatal) when a limit is passed. The
    ///   run stops then, so the error ends the node that charged.
    pub fn charge(&self, usage: &Usage, cost_micros: u64) -> Result<(), NodeError> {
        let tokens = usage.billable_tokens();
        let used_tokens = saturating_add(&self.tokens, tokens);
        let used_cost = saturating_add(&self.cost_micros, cost_micros);
        let why = match (self.max_tokens, self.max_cost_micros) {
            (Some(max), _) if used_tokens > max => format!("token budget of {max} exceeded ({used_tokens} used)"),
            (_, Some(max)) if used_cost > max => {
                format!("cost budget of {max} micro units exceeded ({used_cost} used)")
            }
            _ => return Ok(()),
        };
        self.stop_run(&why);
        Err(NodeError::fatal("limit_exceeded", why))
    }

    /// Add `usage` and `cost_micros` without checking the limits: what the
    /// last answer of a node cost when the node chose to answer within the
    /// budget (it may pass the limit by that one answer, never more).
    pub fn record(&self, usage: &Usage, cost_micros: u64) {
        saturating_add(&self.tokens, usage.billable_tokens());
        saturating_add(&self.cost_micros, cost_micros);
    }

    /// Stop the run when nothing is left of a limit, as a charge past it does,
    /// or when the budget already stopped it (a charge past a limit, a call
    /// it refused).
    ///
    /// @throws NodeError - `limit_exceeded` (fatal) when the budget is spent.
    pub fn stop_if_spent(&self) -> Result<(), NodeError> {
        if !self.is_spent() {
            return Ok(());
        }
        let why = "the run's token or cost budget is spent".to_owned();
        self.stop_run(&why);
        Err(NodeError::fatal("limit_exceeded", why))
    }

    /// Stop the run for `why` (once), as a charge past a limit does: for a
    /// node that finds the budget cannot afford its next call before making it.
    pub fn refuse(&self, why: String) -> NodeError {
        self.stop_run(&why);
        NodeError::fatal("limit_exceeded", why)
    }

    /// Report `why` (the first time) and wake the calls waiting for room:
    /// they end too.
    fn stop_run(&self, why: &str) {
        if !self.exceeded.swap(true, Ordering::AcqRel) {
            (self.on_exceeded)(why.to_owned());
        }
        #[cfg(feature = "parallel-budget")]
        std::mem::take(&mut self.lock_holds().wakers).into_iter().for_each(std::task::Waker::wake);
    }

    /// Whether the budget stopped the run, or nothing is left of a limit.
    pub fn is_spent(&self) -> bool {
        self.exceeded.load(Ordering::Acquire)
            || self.remaining_tokens() == Some(0)
            || self.remaining_cost_micros() == Some(0)
    }

    #[cfg(feature = "parallel-budget")]
    fn lock_holds(&self) -> std::sync::MutexGuard<'_, Holds> {
        self.holds.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Hold what a model call may cost while it runs. A call alone, and any
    /// call of a run without limits, always gets its hold. Next to calls in flight it gets one only once a call of the
    /// run was charged (an estimate before the call misses what a model bills
    /// for an image, so the first call runs alone and tells), and when what
    /// they hold and `estimate` (at least the dearest call of the run so far)
    /// fit in what is left. `None`: wait for a call to end
    /// ([`RunBudget::released`]) and fit the call again.
    #[cfg(feature = "parallel-budget")]
    pub fn try_hold(&self, estimate: CallEstimate) -> Option<BudgetHold<'_>> {
        let mut holds = self.lock_holds();
        let estimate = estimate.max(holds.dearest);
        let fits =
            |held: u64, wanted: u64, left: Option<u64>| left.is_none_or(|left| held.saturating_add(wanted) <= left);
        let known = holds.dearest != CallEstimate::default();
        let room = holds.calls == 0
            || !self.is_limited()
            || (known
                && fits(holds.held.tokens, estimate.tokens, self.remaining_tokens())
                && fits(holds.held.cost_micros, estimate.cost_micros, self.remaining_cost_micros()));
        if !room {
            return None;
        }
        holds.held.tokens = holds.held.tokens.saturating_add(estimate.tokens);
        holds.held.cost_micros = holds.held.cost_micros.saturating_add(estimate.cost_micros);
        holds.calls += 1;
        Some(BudgetHold { budget: self, estimate })
    }

    /// How many model calls hold part of the budget now.
    #[cfg(feature = "parallel-budget")]
    pub fn calls_in_flight(&self) -> u64 {
        self.lock_holds().calls
    }

    /// The version [`RunBudget::released`] waits to change.
    #[cfg(feature = "parallel-budget")]
    pub fn holds_version(&self) -> u64 {
        self.lock_holds().version
    }

    /// Wait until a call that held part of the budget ends after `seen`
    /// ([`RunBudget::holds_version`]).
    ///
    /// @throws NodeError - `limit_exceeded` (fatal) when the budget stops the
    ///   run meanwhile.
    #[cfg(feature = "parallel-budget")]
    pub fn released(&self, seen: u64) -> impl std::future::Future<Output = Result<(), NodeError>> + '_ {
        std::future::poll_fn(move |cx| {
            if self.exceeded.load(Ordering::Acquire) {
                let why = "the run's token or cost budget is spent";
                return std::task::Poll::Ready(Err(NodeError::fatal("limit_exceeded", why)));
            }
            let mut holds = self.lock_holds();
            if holds.version != seen || holds.calls == 0 {
                return std::task::Poll::Ready(Ok(()));
            }
            if !holds.wakers.iter().any(|waker| waker.will_wake(cx.waker())) {
                holds.wakers.push(cx.waker().clone());
            }
            std::task::Poll::Pending
        })
    }

    /// Note what a model call cost: later calls are held at least that much.
    #[cfg(feature = "parallel-budget")]
    pub fn note_call(&self, tokens: u64, cost_micros: u64) {
        let mut holds = self.lock_holds();
        holds.dearest = holds.dearest.max(CallEstimate { tokens, cost_micros });
    }

    #[cfg(feature = "parallel-budget")]
    fn release(&self, estimate: CallEstimate) {
        let wakers = {
            let mut holds = self.lock_holds();
            holds.held.tokens = holds.held.tokens.saturating_sub(estimate.tokens);
            holds.held.cost_micros = holds.held.cost_micros.saturating_sub(estimate.cost_micros);
            holds.calls = holds.calls.saturating_sub(1);
            holds.version = holds.version.wrapping_add(1);
            std::mem::take(&mut holds.wakers)
        };
        wakers.into_iter().for_each(std::task::Waker::wake);
    }

    /// Tokens left, `None` without a token limit.
    pub fn remaining_tokens(&self) -> Option<u64> {
        self.max_tokens.map(|max| max.saturating_sub(self.tokens.load(Ordering::Acquire)))
    }

    /// Cost left in micro units, `None` without a cost limit.
    pub fn remaining_cost_micros(&self) -> Option<u64> {
        self.max_cost_micros.map(|max| max.saturating_sub(self.cost_micros.load(Ordering::Acquire)))
    }

    /// Whether the run has a token or a cost limit.
    pub fn is_limited(&self) -> bool {
        self.max_tokens.is_some() || self.max_cost_micros.is_some()
    }

    /// What the snapshot keeps: the counters and the limits.
    pub fn state(&self) -> BudgetState {
        BudgetState {
            tokens: self.tokens.load(Ordering::Acquire),
            cost_micros: self.cost_micros.load(Ordering::Acquire),
            max_total_tokens: self.max_tokens,
            max_cost_micros: self.max_cost_micros,
        }
    }
}

/// The part of a run's budget a model call holds while it runs
/// ([`RunBudget::try_hold`]), given back when it is dropped.
#[cfg(feature = "parallel-budget")]
#[derive(Debug)]
pub struct BudgetHold<'a> {
    budget: &'a RunBudget,
    estimate: CallEstimate,
}

#[cfg(feature = "parallel-budget")]
impl BudgetHold<'_> {
    /// What the call holds.
    pub fn estimate(&self) -> CallEstimate {
        self.estimate
    }
}

#[cfg(feature = "parallel-budget")]
impl Drop for BudgetHold<'_> {
    fn drop(&mut self) {
        self.budget.release(self.estimate);
    }
}

/// Add `amount` to `counter` without wrapping. Returns the new value.
fn saturating_add(counter: &AtomicU64, amount: u64) -> u64 {
    let mut current = counter.load(Ordering::Acquire);
    loop {
        let next = current.saturating_add(amount);
        match counter.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return next,
            Err(actual) => current = actual,
        }
    }
}

/// The checkpoint of one execution of a node that tracks its turns
/// ([`crate::node::Node::tracks_turns`]), shared by its attempts.
#[derive(Debug, Default)]
pub struct NodeProgress {
    checkpoint: Mutex<Option<serde_json::Value>>,
    /// What the node charged in this execution (every attempt): the run counts
    /// it when the node fails, as it counts a finished node's own usage.
    charged: Mutex<Usage>,
    /// The run has counted this execution (when it ended, or when the run did).
    settled: std::sync::atomic::AtomicBool,
}

impl NodeProgress {
    #[cfg_attr(not(feature = "budgets"), allow(dead_code))]
    pub(crate) fn with(checkpoint: Option<serde_json::Value>) -> Self {
        Self { checkpoint: Mutex::new(checkpoint), ..Self::default() }
    }

    /// Whether the run counted this execution already.
    #[cfg_attr(not(feature = "budgets"), allow(dead_code))]
    pub(crate) fn settle_peek(&self) -> bool {
        self.settled.load(Ordering::Acquire)
    }

    /// Mark this execution counted. Returns `false` when it already was.
    #[cfg_attr(not(feature = "budgets"), allow(dead_code))]
    pub(crate) fn settle(&self) -> bool {
        !self.settled.swap(true, Ordering::AcqRel)
    }

    pub(crate) fn add_charged(&self, usage: &Usage) {
        self.charged.lock().unwrap_or_else(std::sync::PoisonError::into_inner).add(usage);
    }

    #[cfg_attr(not(feature = "budgets"), allow(dead_code))]
    pub(crate) fn charged(&self) -> Usage {
        *self.charged.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn set(&self, state: serde_json::Value) {
        *self.checkpoint.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(state);
    }

    pub(crate) fn get(&self) -> Option<serde_json::Value> {
        self.checkpoint.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn usage(total: u64) -> Usage {
        Usage { prompt_tokens: total, completion_tokens: 0, total_tokens: total, cost_micros: 0, ..Default::default() }
    }

    #[test]
    fn a_charge_past_a_limit_reports_once_and_fails() {
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let log = std::sync::Arc::clone(&seen);
        let budget = RunBudget::new(Some(100), Some(50), (40, 0), Box::new(move |why| log.lock().unwrap().push(why)));
        budget.charge(&usage(50), 10).unwrap();
        assert_eq!(budget.remaining_tokens(), Some(10));
        assert_eq!(budget.remaining_cost_micros(), Some(40));
        let error = budget.charge(&usage(20), 0).unwrap_err();
        assert_eq!(error.kind, "limit_exceeded");
        assert!(!error.retryable);
        assert!(budget.charge(&usage(1), 0).is_err());
        assert_eq!(seen.lock().unwrap().len(), 1, "reported once");
        let state = budget.state();
        assert_eq!((state.tokens, state.cost_micros, state.max_total_tokens), (111, 10, Some(100)));
        // Counters never wrap.
        let huge = RunBudget::limited(Some(u64::MAX), None);
        huge.charge(&usage(u64::MAX - 1), 0).unwrap();
        assert!(huge.charge(&usage(10), 0).is_err() || huge.state().tokens == u64::MAX);
        assert_eq!(huge.state().tokens, u64::MAX);
        let costly = RunBudget::limited(None, Some(50));
        costly.charge(&usage(1_000), 50).unwrap();
        assert!(costly.charge(&usage(0), 1).unwrap_err().message.contains("cost budget of 50"));
        // Without limits it only counts.
        let open = RunBudget::unlimited();
        open.charge(&usage(1_000_000), 1_000_000).unwrap();
        assert_eq!((open.remaining_tokens(), open.is_limited()), (None, false));
    }

    #[cfg(feature = "parallel-budget")]
    fn call(cost_micros: u64) -> CallEstimate {
        CallEstimate { tokens: 0, cost_micros }
    }

    #[cfg(feature = "parallel-budget")]
    #[test]
    fn calls_in_parallel_hold_what_they_may_cost() {
        let budget = RunBudget::limited(None, Some(10_000));
        // Before a call was charged, a second call waits for the first.
        let first = budget.try_hold(call(100)).unwrap();
        assert!(budget.try_hold(call(100)).is_none());
        budget.charge(&usage(0), 3_000).unwrap();
        budget.note_call(0, 3_000);
        drop(first);
        // Then each holds at least the dearest call: 7 000 left affords two.
        let second = budget.try_hold(call(100)).unwrap();
        assert_eq!(second.estimate(), call(3_000));
        let third = budget.try_hold(call(100)).unwrap();
        assert!(budget.try_hold(call(100)).is_none(), "a third would pass what is left");
        assert_eq!(budget.calls_in_flight(), 2);
        drop((second, third));
        assert_eq!(budget.calls_in_flight(), 0);
        // A call alone always runs, even past what is left.
        let alone = budget.try_hold(call(50_000)).unwrap();
        assert_eq!(alone.estimate(), call(50_000));
        // Without a limit nothing is refused.
        let open = RunBudget::unlimited();
        let _held: Vec<_> = (0..3).map(|_| open.try_hold(call(1)).unwrap()).collect();
    }

    #[cfg(feature = "parallel-budget")]
    #[test]
    fn a_waiting_call_wakes_when_a_call_ends_or_the_budget_stops_the_run() {
        use std::future::Future;
        let budget = RunBudget::limited(None, Some(10_000));
        let held = budget.try_hold(call(100)).unwrap();
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let mut wait = std::pin::pin!(budget.released(budget.holds_version()));
        assert!(wait.as_mut().poll(&mut cx).is_pending());
        drop(held);
        assert!(matches!(wait.as_mut().poll(&mut cx), std::task::Poll::Ready(Ok(()))));
        let _held = budget.try_hold(call(100)).unwrap();
        let mut stopped = std::pin::pin!(budget.released(budget.holds_version()));
        assert!(stopped.as_mut().poll(&mut cx).is_pending());
        let _refused = budget.refuse("spent".to_owned());
        let std::task::Poll::Ready(Err(error)) = stopped.as_mut().poll(&mut cx) else { panic!("still waiting") };
        assert_eq!(error.kind, "limit_exceeded");
        assert!(budget.is_spent());
    }

    #[test]
    fn progress_keeps_the_last_checkpoint() {
        let progress = NodeProgress::with(None);
        assert!(progress.get().is_none());
        progress.set(serde_json::json!({"turn": 1}));
        progress.set(serde_json::json!({"turn": 2}));
        assert_eq!(progress.get(), Some(serde_json::json!({"turn": 2})));
    }
}
