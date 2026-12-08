//! Which node of the workflow is running, for the calls it makes.
//!
//! The engine runs a node in one task, and its model and tool calls are
//! awaited inside it, so a task-local says which node a call belongs to. A
//! call made from a task the node spawned has no node: its messages say so.

use std::future::Future;
use std::sync::Arc;

#[derive(Clone)]
struct Scope {
    node: Arc<str>,
    /// The node is recorded whole: what it calls inside is part of its answer.
    whole: bool,
}

tokio::task_local! {
    static NODE: Scope;
}

/// Run `future` as the work of node `id`. `whole` says the node's answer is
/// recorded as a whole, so the calls it makes inside are not recorded again.
pub async fn within<F: Future>(id: Arc<str>, whole: bool, future: F) -> F::Output {
    NODE.scope(Scope { node: id, whole }, future).await
}

/// The node whose work is running, if any.
pub fn current() -> Option<Arc<str>> {
    NODE.try_with(|scope| Arc::clone(&scope.node)).ok()
}

/// Whether the running node is recorded whole.
pub fn inside_recorded_node() -> bool {
    NODE.try_with(|scope| scope.whole).unwrap_or(false)
}
