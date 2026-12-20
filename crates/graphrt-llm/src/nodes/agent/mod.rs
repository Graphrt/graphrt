//! `agent` node: a tool-calling loop.
//!
//! Each iteration calls the model with the available tools, runs the tool
//! calls it requests (concurrently when `parallel_tool_calls` is on) and feeds
//! the results back, until the model answers without calling tools. On the
//! last allowed iteration the tools stay declared (providers require that when
//! the history contains tool calls) but the model may not call them
//! (`tool_choice: none`), so the run always ends with an answer.
//!
//! Streaming: every turn streams its answer text on field `text` token by
//! token (reasoning on `reasoning`), including turns that may still call
//! tools, so the final answer reaches the client as it is generated.
//! Tool-call fragments are never streamed as text. Once a turn produces its
//! first tool-call fragment, the rest of that turn's text is no longer
//! streamed. Text a turn streamed before its tool calls (a *preamble* such as
//! "Let me look that up.") cannot be taken back, so it stays part of the
//! answer: the `text` output is every streamed preamble followed by the final
//! answer, separated by a blank line (streamed as its own `"\n\n"` chunk),
//! and the streamed text always equals the `text` output. The full text of a
//! turn that called tools is also reported as an `agent_thought` progress
//! event (`streamed: true` when part of it was streamed).
//!
//! `stream_tool_turns: false` restores buffered tool turns: only the final
//! answer is streamed (as one chunk when the turn could still have called
//! tools) and preambles are reported only as `agent_thought`, never in `text`.
//!
//! Tool-call arguments that are not a JSON object are not executed; the model
//! receives an error result explaining the problem so it can retry the call.
//!
//! Tools come from the [`ToolRegistry`] service and are referenced as
//! `provider/name` (or `provider/*` for every tool of a provider). Tools listed
//! in `require_approval` pause the run before they execute; other calls of the
//! same turn run immediately. The host resumes with `{"approved": true|false}`
//! for every pending call, or per call with `{"approvals": {"<call id>": true}}`,
//! optionally with a `reason`. Calls without a decision (including when the
//! resume input is missing or not understood) keep the run paused.
//!
//! Tool results may carry images (see `docs/tool-images.md`): they are checked
//! against the limits of [`check_images`] (invalid ones are dropped with a
//! note to the model) and follow the result text in the `tool` message.
//! `keep_tool_images` (default 3, `null` for all) bounds how many image-bearing
//! results keep their images.
//!
//! `tool_context` sends per-run values (e.g. the end user's JWT) to the tools of
//! a provider beside their arguments, as a [`ToolCallContext`]. The model never
//! sees them, they are never recorded, and they are only rendered (with secrets
//! exposed) for providers that [accept secrets](ToolRuntime::accepts_secrets);
//! any other provider fails the node. The values are registered as run secrets
//! and scrubbed from tool results and logged arguments.
//!
//! `skills` attaches installed skills (see [`graphrt_core::skill`]): the system
//! prompt gets one line per skill, and the model loads a skill's instructions
//! with the `load_skill` tool when a task needs them. Tools the owner granted
//! to a skill are offered to the model only after that skill was loaded in the
//! run, and wait for approval unless the grant says otherwise. An agent
//! without `skills` does none of this. The code is behind the cargo feature
//! `skills`: without it, a node that lists skills is a configuration error.
//!
//! `learning` adds the approved lessons of one agent, and of the run's user,
//! to the system prompt (see [`graphrt_core::learning`]). The node only reads
//! lessons. Nothing is learned during a run. The code is behind the cargo
//! feature `learning`: without it, a node with `learning` is a configuration
//! error.
//!
//! `context_window` keeps the conversation of a long loop inside the model's
//! context window (see [`crate::context`]): by default it acts when the
//! provider refuses a turn for its size, trims the conversation and sends the
//! turn once more. A tool call is never parted from its result. The code is
//! behind the cargo feature `context`: without it nothing is trimmed, and a
//! node that sets `context_window` to anything but `off` is a configuration
//! error.
//!
//! Progress events: `agent_step`, `agent_thought`, `tool_call`, `tool_result`,
//! `tool_denied`, `skill_tool_unavailable`, `lessons_applied`, `lessons_not_moved`, `context_trimmed`. Outputs: `text`, `tool_calls`
//! (`[{name, provider, tool, arguments, result, is_error, images}]`), `ui` (the UI blocks of
//! successful tool results, see [`graphrt_core::ui`]; never sent to the model), `files` (feature
//! `tool-files`: the files successful tool results returned, see
//! `graphrt_core::tool::collect_files`; never sent to the model), `context`
//! (feature `context`, only when the guard removed something:
//! `{removed_messages, summarized}`), `iterations`,
//! `stopped_reason` (`completed`, `max_iterations` or `length`), `usage`.

mod approval;
mod calls;
mod checkpoint;
mod config;
mod log;
mod run;
mod state;
#[cfg(test)]
mod tests;
mod tools;
mod turn;

#[cfg(not(feature = "context"))]
pub(crate) use config::asks_for_context_guard;
pub use config::{AgentConfig, MAX_ITERATIONS_LIMIT, ToolRef};

use std::sync::Arc;

use futures::future::BoxFuture;
use graphrt_core::dsl::NodeDoc;
use graphrt_core::node::{ConfigError, NodeResult, parse_config};
use graphrt_core::{Node, NodeContext, Selector};

#[cfg(not(all(feature = "memory", feature = "subagents")))]
use serde_json::Value as Json;

#[cfg(feature = "context")]
use crate::context::ContextWindow;

#[cfg(feature = "learning")]
use config::{Learning, parse_learning};
use config::{ProviderContext, parse_tool_context};

/// The `agent` node.
#[derive(Debug)]
pub struct AgentNode {
    config: AgentConfig,
    refs: Vec<(String, String)>,
    /// Parsed `tool_context`.
    tool_context: Vec<ProviderContext>,
    /// Parsed `learning`.
    #[cfg(feature = "learning")]
    learning: Option<Learning>,
    /// Parsed `context_window`.
    #[cfg(feature = "context")]
    context: ContextWindow,
    /// Parsed `long_term_memory`.
    #[cfg(feature = "memory")]
    memory: Option<crate::memory::LongTermMemory>,
    /// Parsed `subagents`.
    #[cfg(feature = "subagents")]
    subagents: Option<crate::subagents::Subagents>,
}

impl AgentNode {
    pub fn from_doc(doc: &NodeDoc) -> Result<Self, ConfigError> {
        let config: AgentConfig = parse_config(doc)?;
        if config.max_iterations == 0 || config.max_iterations > MAX_ITERATIONS_LIMIT {
            return Err(ConfigError::new(doc, format!("max_iterations must be between 1 and {MAX_ITERATIONS_LIMIT}")));
        }
        if config.max_tool_calls == Some(0) {
            return Err(ConfigError::new(doc, "max_tool_calls must be at least 1"));
        }
        if let Some(budget) = config.budget {
            let limits = [budget.max_total_tokens, budget.max_cost_micros];
            if limits.iter().all(Option::is_none) || limits.contains(&Some(0)) {
                return Err(ConfigError::new(
                    doc,
                    "budget needs `max_total_tokens` or `max_cost_micros`, each at least 1",
                ));
            }
        }
        let refs = config
            .tools
            .iter()
            .map(|r| {
                r.split()
                    .ok_or_else(|| ConfigError::new(doc, format!("invalid tool reference {r:?}; use `provider/name`")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let tool_context = parse_tool_context(doc, &config.tool_context, &refs)?;
        // Without the feature the field is still read, so that a workflow that
        // relies on skills fails here instead of running without them.
        #[cfg(not(feature = "skills"))]
        if !config.skills.is_empty() {
            return Err(ConfigError::new(doc, "`skills` needs a build with skill support (cargo feature `skills`)"));
        }
        #[cfg(not(feature = "learning"))]
        if config.learning.is_some() {
            return Err(ConfigError::new(
                doc,
                "`learning` needs a build with self learning support (cargo feature `learning`)",
            ));
        }
        #[cfg(feature = "learning")]
        let learning = parse_learning(doc, config.learning.as_ref())?;
        #[cfg(not(feature = "context"))]
        if asks_for_context_guard(config.context_window.as_ref()) {
            return Err(ConfigError::new(
                doc,
                "`context_window` needs a build with the context guard (cargo feature `context`)",
            ));
        }
        #[cfg(feature = "context")]
        let context = ContextWindow::parse(doc, config.context_window.as_ref())?;
        #[cfg(not(feature = "memory"))]
        if !matches!(config.long_term_memory, None | Some(Json::Null | Json::Bool(false)))
            && config.long_term_memory.as_ref().and_then(Json::as_str) != Some("off")
        {
            return Err(ConfigError::new(
                doc,
                "`long_term_memory` needs a build with memory support (cargo feature `memory`)",
            ));
        }
        #[cfg(feature = "memory")]
        let memory = crate::memory::parse(doc, config.long_term_memory.as_ref())?;
        #[cfg(feature = "memory")]
        if memory.is_some() && refs.iter().any(|(provider, _)| provider == crate::memory::MEMORY_PROVIDER) {
            return Err(ConfigError::new(
                doc,
                "an agent with `long_term_memory` cannot also list tools of a provider named `memory`",
            ));
        }
        #[cfg(not(feature = "subagents"))]
        if config.subagents.as_ref().and_then(Json::as_array).is_some_and(|list| !list.is_empty()) {
            return Err(ConfigError::new(doc, "`subagents` needs a build with subagents (cargo feature `subagents`)"));
        }
        #[cfg(feature = "subagents")]
        let subagents = crate::subagents::parse(
            doc,
            config.subagents.as_ref(),
            config.max_parallel_subagents,
            config.max_subagent_calls,
        )?;
        #[cfg(feature = "subagents")]
        if subagents.is_some() && refs.iter().any(|(provider, _)| provider == crate::subagents::SUBAGENT_PROVIDER) {
            return Err(ConfigError::new(
                doc,
                "an agent with `subagents` cannot also list tools of a provider named `subagents`",
            ));
        }
        Ok(Self {
            config,
            refs,
            tool_context,
            #[cfg(feature = "learning")]
            learning,
            #[cfg(feature = "context")]
            context,
            #[cfg(feature = "memory")]
            memory,
            #[cfg(feature = "subagents")]
            subagents,
        })
    }
}

impl Node for AgentNode {
    fn run(&self, ctx: NodeContext) -> BoxFuture<'_, NodeResult> {
        Box::pin(self.execute(ctx))
    }

    /// The loop charges the budget per model turn and keeps a checkpoint per turn.
    fn tracks_turns(&self) -> bool {
        true
    }

    fn inputs(&self) -> Vec<Selector> {
        let cfg = &self.config;
        let mut out: Vec<Selector> = cfg.query.selectors().cloned().collect();
        if let Some(i) = &cfg.instruction {
            out.extend(i.selectors().cloned());
        }
        if let Some(memory) = &cfg.memory {
            out.extend(memory.selectors());
        }
        out.extend(cfg.vision.selectors());
        out.extend(cfg.model.selectors());
        out.extend(self.tool_context.iter().flat_map(|(_, t)| t).flat_map(|(_, t)| t.selectors().cloned()));
        #[cfg(feature = "learning")]
        if let Some(user) = self.learning.as_ref().and_then(|learning| learning.user.as_ref()) {
            out.extend(user.selectors().cloned());
        }
        #[cfg(feature = "context")]
        out.extend(self.context.selectors());
        out
    }
}

/// Factory for the node registry.
pub fn factory(doc: &NodeDoc) -> Result<Arc<dyn Node>, ConfigError> {
    Ok(Arc::new(AgentNode::from_doc(doc)?))
}
