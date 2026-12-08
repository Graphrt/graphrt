//! Which node of the workflow is running, for the calls it makes.
//!
//! The engine runs a node in one task, and its model and tool calls are
//! awaited inside it, so a task-local says which node a call belongs to. A
//! call made from a task the node spawned has no node: its messages say so.

use std::future::Future;
use std::sync::Arc;

tokio::task_local! {
    static NODE: Arc<str>;
}

/// Run `future` as the work of node `id`.
pub async fn within<F: Future>(id: Arc<str>, future: F) -> F::Output {
    NODE.scope(id, future).await
}

/// The node whose work is running, if any.
pub fn current() -> Option<Arc<str>> {
    NODE.try_with(Arc::clone).ok()
}
