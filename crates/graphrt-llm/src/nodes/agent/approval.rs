//! Approval of tool calls: which calls wait for a person, the pause, and the decisions on resume.

use std::collections::HashMap;

use graphrt_core::node::{NodeOutcome, NodeResult, PauseRequest};
use graphrt_core::tool::ToolOutput;
use graphrt_core::value::Value;
use graphrt_core::{NodeContext, NodeError};
use serde_json::{Value as Json, json};

use crate::types::ToolCall;

use super::AgentNode;
use super::calls::log_arguments;
use super::state::AgentState;
use super::tools::{BoundTool, bound_tool, matches_tool};

/// Host decision for paused tool calls.
#[derive(Debug, Default)]
struct Approvals {
    pub(super) all: Option<bool>,
    per_call: HashMap<String, bool>,
    pub(super) reason: Option<String>,
}

impl Approvals {
    /// Recognized forms: `true`/`false`, `{"approved": bool}`,
    /// `{"approvals": {"<call id>": bool}}` (both may be combined, per-call wins),
    /// plus an optional `reason`. Anything else decides nothing.
    fn from_input(input: Option<&Value>) -> Self {
        let mut out = Self::default();
        match input {
            Some(Value::Bool(b)) => out.all = Some(*b),
            Some(Value::Object(map)) => {
                out.all = map.get("approved").and_then(Value::as_bool);
                if let Some(Value::Object(per)) = map.get("approvals") {
                    for (id, v) in per.iter() {
                        if let Some(b) = v.as_bool() {
                            out.per_call.insert(id.clone(), b);
                        }
                    }
                }
                out.reason = map.get("reason").and_then(Value::as_str).map(str::to_owned);
            }
            _ => {}
        }
        out
    }

    /// `Some(true)` approved, `Some(false)` denied, `None` no decision yet.
    fn decision(&self, id: &str) -> Option<bool> {
        self.per_call.get(id).copied().or(self.all)
    }
}

impl AgentNode {
    /// Whether a call of `tool` waits for a person: the agent lists it in
    /// `require_approval`, a skill grant asks first, or the tool declares a
    /// `send` or `pay` effect (or one of `ask_before_effects`) that neither
    /// `auto_approve` nor a skill grant without asking lets through.
    pub(super) fn needs_approval(&self, tool: &BoundTool) -> bool {
        tool.asks_first()
            || matches_tool(&self.config.require_approval, tool)
            || (self.effects_wait(tool)
                && !tool.granted_without_asking()
                && !matches_tool(&self.config.auto_approve, tool))
    }

    /// Whether `tool` declares an effect that waits: `send`, `pay`, or one the agent's
    /// `ask_before_effects` lists.
    fn effects_wait(&self, tool: &BoundTool) -> bool {
        tool.spec.needs_approval()
            || tool.spec.effects.iter().any(|effect| self.config.ask_before_effects.contains(effect))
    }

    pub(super) fn call_needs_approval(&self, tools: &[BoundTool], call: &ToolCall) -> bool {
        bound_tool(tools, call).is_some_and(|t| self.needs_approval(t))
    }

    /// Whether a call cut while it ran may be made again: a read only built in
    /// tool, or one the owner listed in `retry_safe_tools`.
    pub(super) fn retry_safe(&self, tool: &BoundTool) -> bool {
        // Read only tools of this crate, known by where they come from: the
        // recall of the agent's own memory (a reserved provider) and the skill
        // tools. Registry providers are trusted by the owner's list only.
        #[allow(unused_mut)]
        let mut read_only = false;
        #[cfg(feature = "memory")]
        {
            read_only |= tool.provider == crate::memory::MEMORY_PROVIDER && tool.name == "recall";
        }
        #[cfg(feature = "skills")]
        {
            read_only |= tool.skill_tool;
        }
        read_only
            || self.config.retry_safe_tools.iter().any(|r| {
                r == "*"
                    || *r == tool.exposed
                    || *r == format!("{}/{}", tool.provider, tool.name)
                    || *r == format!("{}/*", tool.provider)
            })
    }

    /// Apply the host's decisions to the pending calls. Returns the calls that
    /// still have no decision.
    pub(super) async fn apply_decisions(
        &self,
        ctx: &NodeContext,
        state: &mut AgentState,
        tools: &[BoundTool],
        input: Option<&Value>,
    ) -> Vec<ToolCall> {
        let decisions = Approvals::from_input(input);
        let mut approved = Vec::new();
        let mut undecided = Vec::new();
        for call in std::mem::take(&mut state.pending) {
            match decisions.decision(&call.id) {
                Some(true) => approved.push(call),
                Some(false) => self.deny(ctx, state, tools, &call, decisions.reason.as_deref()),
                None => undecided.push(call),
            }
        }
        // Still pending while the approved ones run, so a checkpoint keeps them.
        state.pending.clone_from(&undecided);
        self.run_calls(ctx, state, tools, approved).await;
        undecided
    }

    pub(super) fn pause(&self, state: &AgentState, tools: &[BoundTool]) -> NodeResult {
        let calls: Vec<Json> = state
            .pending
            .iter()
            .map(|c| {
                let mut call = json!({"id": c.id, "name": c.name, "arguments": log_arguments(c, tools)});
                // What the call would do, for whoever approves it.
                if let Some(tool) = bound_tool(tools, c).filter(|tool| !tool.spec.effects.is_empty())
                    && let Some(fields) = call.as_object_mut()
                {
                    let effects: Vec<&str> = tool.spec.effects.iter().map(|e| e.as_str()).collect();
                    fields.insert("effects".to_owned(), json!(effects));
                }
                call
            })
            .collect();
        let saved = serde_json::to_value(state)
            .map_err(|e| NodeError::fatal("agent_state", format!("cannot save agent state: {e}")))?;
        #[allow(unused_mut)]
        let mut data = json!({"calls": calls});
        // Only children wait: the nodes inside them reported why, this node passes it on.
        #[allow(unused_mut)]
        let mut kind = "tool_approval".to_owned();
        #[cfg(feature = "subagents")]
        if !state.children.paused.is_empty() {
            if state.pending.is_empty() {
                kind = graphrt_core::node::CHILD_PAUSE.to_owned();
            }
            if let Some(fields) = data.as_object_mut() {
                fields.insert("children".to_owned(), json!(state.children.reasons()));
            }
        }
        Ok(NodeOutcome::Paused(PauseRequest { kind, data: Value::from_json(data), state: saved }))
    }

    /// Whether the loop must pause: calls wait for approval, or children wait.
    pub(super) fn must_pause(state: &AgentState) -> bool {
        #[cfg(feature = "subagents")]
        if !state.children.paused.is_empty() {
            return true;
        }
        !state.pending.is_empty()
    }

    fn deny(
        &self,
        ctx: &NodeContext,
        state: &mut AgentState,
        tools: &[BoundTool],
        call: &ToolCall,
        reason: Option<&str>,
    ) {
        let text = match reason {
            Some(r) if !r.is_empty() => format!("The user did not approve this tool call: {r}"),
            _ => "The user did not approve this tool call.".to_owned(),
        };
        ctx.progress("tool_denied", Value::from_json(json!({"id": call.id, "name": call.name})));
        self.record(state, tools, call, ToolOutput::error(text));
    }
}
