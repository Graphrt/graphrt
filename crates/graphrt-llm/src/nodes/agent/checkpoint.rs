//! Checkpoints: keeping the state of a turn, and settling the calls an interrupted attempt had started.

use graphrt_core::tool::ToolOutput;
use graphrt_core::value::Value;
use graphrt_core::{NodeContext, NodeError};
use serde_json::{Value as Json, json};

use super::AgentNode;
#[cfg(feature = "memory")]
use super::log::memory_writes;
use super::state::AgentState;
use super::tools::{BoundTool, BoundTools, bound_tool};

/// A mark of one start over, different for every one (the time, and the
/// attempt within it).
pub(super) fn restart_mark(ctx: &NodeContext) -> String {
    format!("{:x}-{}", ctx.clock.now_ms(), ctx.attempt)
}

impl AgentNode {
    /// Keep `state` as the checkpoint of this execution (nothing outside an
    /// engine). A state that cannot be encoded is not kept: the next attempt
    /// then starts over, as before checkpoints.
    pub(super) fn save(ctx: &NodeContext, state: &AgentState) {
        if !ctx.keeps_checkpoints() {
            return;
        }
        match serde_json::to_value(state) {
            Ok(value) => ctx.checkpoint(value),
            Err(error) => {
                eprintln!("agent {}: checkpoint not kept: {error}", ctx.node_id);
                ctx.progress("checkpoint_skipped", Value::from_json(json!({"error": error.to_string()})));
            }
        }
    }

    /// The calls an interrupted attempt had started: a safe one runs again, one
    /// that needs approval waits for it again, any other gets a result saying
    /// it was not repeated.
    pub(super) async fn settle_interrupted(&self, ctx: &NodeContext, state: &mut AgentState, tools: &[BoundTool]) {
        let started = std::mem::take(&mut state.started);
        // Calls that never started run now, as they would have.
        let mut again = std::mem::take(&mut state.queued);
        if started.is_empty() && again.is_empty() {
            return;
        }
        for call in started {
            let tool = bound_tool(tools, &call);
            ctx.progress("tool_interrupted", Value::from_json(json!({"id": call.id, "name": call.name})));
            if tool.is_some_and(|t| self.needs_approval(t)) {
                state.pending.push(call);
            } else if tool.is_some_and(|t| self.retry_safe(t)) {
                again.push(call);
            } else {
                let message = "interrupted: this call was started and its outcome is unknown. It was not repeated.";
                self.record(state, tools, &call, ToolOutput::error(message));
            }
        }
        // In the order the model made them (a few calls: a plain pass, no sort).
        let order: Vec<String> = state
            .messages
            .iter()
            .rev()
            .find(|m| !m.tool_calls.is_empty())
            .map(|m| m.tool_calls.iter().map(|c| c.id.clone()).collect())
            .unwrap_or_default();
        let mut ordered = Vec::with_capacity(again.len());
        for id in &order {
            if let Some(at) = again.iter().position(|call| call.id == *id) {
                ordered.push(again.swap_remove(at));
            }
        }
        ordered.append(&mut again);
        self.run_calls(ctx, state, tools, ordered).await;
    }

    /// The state saved by a pause or a checkpoint, with this attempt's memory attached.
    #[cfg_attr(not(feature = "memory"), allow(unused_variables))]
    pub(super) fn restore_state(bound: &BoundTools, saved: Json) -> Result<AgentState, NodeError> {
        #[allow(unused_mut)]
        let mut state: AgentState =
            serde_json::from_value(saved).map_err(|e| NodeError::fatal("invalid_resume_state", e.to_string()))?;
        #[cfg(feature = "memory")]
        {
            bound.memory.count_writes(memory_writes(&state.log));
            state.memory = bound.memory.clone();
            state.memory.read_all(&state.messages);
        }
        Ok(state)
    }
}
