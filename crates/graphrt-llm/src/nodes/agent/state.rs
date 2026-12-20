//! The loop state: the tool log, what a pause or a checkpoint keeps, and why the loop ended.

use graphrt_core::event::Usage;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

#[cfg(feature = "context")]
use crate::context::ContextState;

use crate::nodes::common::FinishCheck;
use crate::types::{ChatResponse, Message, ToolCall};

/// One executed (or rejected) tool call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct ToolLogEntry {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) provider: String,
    pub(super) tool: String,
    /// Parsed arguments, or the raw text when the model sent malformed JSON.
    pub(super) arguments: Json,
    pub(super) result: String,
    pub(super) is_error: bool,
    /// Images sent to the model with the result.
    #[serde(default)]
    pub(super) images: usize,
    /// UI blocks in the tool's structured result (see [`graphrt_core::ui`]), for the host.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) ui: Vec<Json>,
    /// Files in the tool's structured result (see [`collect_files`]), for the host.
    #[cfg(feature = "tool-files")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) files: Vec<Json>,
}

/// Persistable loop state, used to pause for tool approval.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct AgentState {
    pub(super) messages: Vec<Message>,
    pub(super) iteration: u32,
    pub(super) log: Vec<ToolLogEntry>,
    pub(super) usage: Usage,
    /// Calls awaiting approval.
    pub(super) pending: Vec<ToolCall>,
    /// Tools already asked once to be called again with their required arguments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) reasked: Vec<String>,
    /// Answer text streamed so far (preambles of tool-calling turns).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) answer: String,
    /// Skills loaded in this run: their granted tools are offered to the model.
    #[cfg(feature = "skills")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) loaded_skills: Vec<String>,
    /// This run reads learned notes: a skill it loads is told they still apply.
    #[cfg(all(feature = "skills", feature = "learning"))]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) has_notes: bool,
    /// What `pii_guard: warn` found in the turns of this run.
    #[cfg(feature = "pii-guard")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) pii_findings: Vec<String>,
    /// What the context guard learned and removed in this run.
    #[cfg(feature = "context")]
    #[serde(default, skip_serializing_if = "ContextState::is_empty")]
    pub(super) context: ContextState,
    /// The memory of this node run: attached again on resume, never saved.
    #[cfg(feature = "memory")]
    #[serde(skip)]
    pub(super) memory: crate::memory::RunMemory,
    /// Child runs of `subagents`: how many were started, those that wait.
    #[cfg(feature = "subagents")]
    #[serde(default, skip_serializing_if = "crate::subagents::ChildState::is_empty")]
    pub(super) children: crate::subagents::ChildState,
    /// Calls running when the checkpoint was kept: an attempt that restores
    /// it does not know their outcome.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) started: Vec<ToolCall>,
    /// Calls of the turn that had not started yet (one after another, or
    /// children after the plain calls): an attempt that restores runs them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) queued: Vec<ToolCall>,
    /// Tool calls the model made in this run of the node (`max_tool_calls`).
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub(super) tool_calls: usize,
    /// Cost of the node's turns so far, in micro units (the step's own `budget`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(super) cost_micros: u64,
    /// Tokens and cost of the last model turn, to tell whether the budget
    /// affords another one.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(super) last_turn_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(super) last_turn_cost: u64,
    /// A mark of the start over that happened because the checkpoint of an
    /// earlier attempt could not be read: it is in the idempotency keys, so
    /// the new turns' calls never take the keys of the earlier ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) restart: Option<String>,
    /// The mark of a start over that applies once the approved calls of the
    /// resume ran (they keep the keys they had).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) restart_next: Option<String>,
    /// The run was told once that this model has no price.
    #[serde(skip)]
    pub(super) price_reported: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
pub(super) fn is_zero(value: &u64) -> bool {
    *value == 0
}

#[allow(clippy::trivially_copy_pass_by_ref)]
pub(super) fn is_zero_usize(value: &usize) -> bool {
    *value == 0
}

/// Why the loop ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum StopReason {
    /// The model answered without calling tools.
    Completed,
    /// The iteration limit forced a final answer without tools.
    MaxIterations,
    /// The final answer was cut off by the output token limit.
    Length,
    /// The provider ended the turn with a reason graphrt does not recognize.
    Unrecognized(String),
    /// A `subagents` entry with `handoff: true` answered for this agent.
    #[cfg(feature = "subagents")]
    Handoff,
    /// The run's or the step's token or cost budget did not afford another
    /// tool turn: the last turn answered without tools.
    Budget,
    /// The step's `max_tool_calls` was reached: the last turn answered without tools.
    MaxToolCalls,
}

impl StopReason {
    pub(super) fn as_str(&self) -> String {
        match self {
            StopReason::Completed => "completed".into(),
            StopReason::MaxIterations => "max_iterations".into(),
            StopReason::Length => "length".into(),
            StopReason::Unrecognized(reason) => format!("finish:{reason}"),
            #[cfg(feature = "subagents")]
            StopReason::Handoff => "handoff".into(),
            StopReason::Budget => "budget".into(),
            StopReason::MaxToolCalls => "max_tool_calls".into(),
        }
    }
}

/// Whether a turn offers tools, and whether it is the last one the iteration limit allows.
#[derive(Clone, Copy, Debug)]
pub(super) struct TurnTools {
    pub(super) offered: bool,
    pub(super) final_turn: bool,
    /// The budget ran low: this is the answer it leaves room for.
    pub(super) answer_for_budget: bool,
}

impl TurnTools {
    /// The model may call tools: they are offered and this is not the forced final turn.
    pub(super) fn callable(self) -> bool {
        self.offered && !self.final_turn
    }
}

/// One model turn: the response, how many leading bytes of its text were
/// already streamed, its finish check, and whether it streamed live.
pub(super) struct Turn {
    pub(super) response: ChatResponse,
    pub(super) streamed: usize,
    pub(super) finish: FinishCheck,
    pub(super) live: bool,
    /// The budget limited the output below the node's own limit.
    pub(super) capped: bool,
}
