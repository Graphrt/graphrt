//! A run of the node: starting or resuming it, the loop, and its outputs.

use std::sync::Arc;

#[cfg(feature = "learning")]
use graphrt_core::learning::{LessonScope, Lessons};
use graphrt_core::node::{NodeOutcome, NodeResult};
use graphrt_core::value::Value;
use graphrt_core::{NodeContext, NodeError, NodeOutput};
use serde_json::json;

use crate::nodes::common::{model_for, usage_value};
use crate::types::{ChatModel, ContentPart, Message, Role};

use super::AgentNode;
use super::checkpoint::restart_mark;
#[cfg(feature = "memory")]
use super::log::turn_digest;
#[cfg(feature = "tool-files")]
use super::state::ToolLogEntry;
use super::state::{AgentState, StopReason, TurnTools};
use super::tools::BoundTool;
use super::turn::read_calls_written_as_text;

/// The outcome of a finished loop: its outputs, and the digest of its tool
/// activity for the conversation's memory (feature `memory`).
fn finished(ctx: &NodeContext, state: AgentState, text: String, stop: &StopReason) -> NodeOutcome {
    #[cfg(feature = "memory")]
    let digest = turn_digest(&state.log, ctx.secret_values().as_deref());
    #[cfg(not(feature = "memory"))]
    let _ = ctx;
    let outcome = agent_outputs(state, text, stop);
    #[cfg(feature = "memory")]
    let outcome = match (outcome, digest) {
        (NodeOutcome::Completed(output), Some(digest)) => NodeOutcome::Completed(output.with("turn_digest", digest)),
        (outcome, _) => outcome,
    };
    outcome
}

/// The node outputs of a finished loop.
fn agent_outputs(state: AgentState, final_text: String, stop: &StopReason) -> NodeOutcome {
    let log: Vec<Value> = state
        .log
        .iter()
        .map(|e| {
            Value::from_json(json!({
                "name": e.name, "provider": e.provider, "tool": e.tool,
                "arguments": e.arguments, "result": e.result, "is_error": e.is_error, "images": e.images,
            }))
        })
        .collect();
    let ui: Vec<Value> = state.log.iter().flat_map(|e| e.ui.iter().cloned().map(Value::from_json)).collect();
    let output =
        NodeOutput::new().with("text", final_text).with("tool_calls", Value::from(log)).with("ui", Value::from(ui));
    #[cfg(feature = "tool-files")]
    let output = output.with("files", Value::array(produced_files(&state.log)));
    // Present only when the model was not sent everything.
    #[cfg(feature = "context")]
    let output = match state.context.report() {
        Some(report) => output.with("context", Value::from_json(report)),
        None => output,
    };
    #[cfg(feature = "pii-guard")]
    let output = if state.pii_findings.is_empty() {
        output
    } else {
        output.meta("warnings", crate::nodes::pii_guard::warnings(&state.pii_findings))
    };
    output
        .with("iterations", i64::from(state.iteration))
        .with("stopped_reason", stop.as_str())
        .with("usage", usage_value(&state.usage))
        .usage(state.usage)
        .into()
}

/// The files of every tool result, in call order. A file returned more than once
/// (written, then overwritten) appears once, where it was returned last.
#[cfg(feature = "tool-files")]
fn produced_files(log: &[ToolLogEntry]) -> Vec<Value> {
    // The log is this node's own state (never model or tool JSON), so its file objects are trusted.
    let files: Vec<Value> =
        log.iter().flat_map(|entry| entry.files.iter().cloned().map(Value::from_json_trusted)).collect();
    let identity =
        |value: &Value| value.as_file().map(|file| (file.reference.clone(), file.url.clone(), file.name.clone()));
    let mut unique: Vec<Value> = Vec::with_capacity(files.len());
    for file in files {
        unique.retain(|earlier| identity(earlier) != identity(&file));
        unique.push(file);
    }
    unique
}

impl AgentNode {
    /// The approved lessons this run reads, as a section for the system
    /// prompt (empty without `learning` or without lessons).
    #[cfg(feature = "learning")]
    async fn lesson_notes(&self, ctx: &NodeContext) -> Result<String, NodeError> {
        let Some(learning) = &self.learning else { return Ok(String::new()) };
        let lessons = ctx.require_service::<Lessons>("lesson source (graphrt_core::learning::Lessons)")?;
        let user = learning.user.as_ref().map(|user| user.render(&ctx.pool)).filter(|user| !user.trim().is_empty());
        // Scoped as memory is: the same id from two sources is two users.
        let run_user = crate::user_scope::run_user(ctx, user, "invalid_learning_scope", "learning")?;
        let scope = LessonScope { agent: learning.agent.clone(), user: run_user.user };
        let failed = |e: graphrt_core::learning::LearningError| NodeError::fatal(e.kind, e.to_string());
        // Lessons kept under the id without its source move to it, for a source the host named.
        // A store that cannot be written (a read only directory) still serves the run: the old
        // lessons are not read then, and the run says so.
        if run_user.host_named
            && let Err(error) = lessons.0.adopt(&scope, "agent").await
        {
            // The cause (a path, an OS error) goes to the host's log, not to the run's client.
            eprintln!("agent {}: lessons kept before user sources not moved: {error}", ctx.node_id);
            ctx.progress("lessons_not_moved", Value::from_json(json!({"agent": scope.agent, "kind": error.kind})));
        }
        let notes = lessons.0.notes(&scope).await.map_err(failed)?;
        if !notes.is_empty() {
            ctx.progress("lessons_applied", Value::from_json(json!({"agent": scope.agent, "ids": notes.ids})));
        }
        Ok(notes.text)
    }

    /// The conversation a run starts with. Each of `sections` (the skill
    /// catalog, the learned notes) follows the instruction in the system
    /// message. Without an instruction they are the whole system message.
    /// `images` are the vision inputs of the user message.
    fn initial_state(
        &self,
        ctx: &NodeContext,
        sections: &[&str],
        images: Vec<ContentPart>,
    ) -> Result<AgentState, NodeError> {
        let cfg = &self.config;
        let pool = &ctx.pool;
        let mut messages = Vec::new();
        let mut system = cfg.instruction.as_ref().map(|instruction| instruction.render(pool)).unwrap_or_default();
        for section in sections.iter().filter(|section| !section.is_empty()) {
            if !system.trim().is_empty() {
                system.push_str("\n\n");
            }
            system.push_str(section);
        }
        if !system.trim().is_empty() {
            messages.push(Message::system(system));
        }
        if let Some(memory) = &cfg.memory {
            messages.extend(memory.history(pool)?);
        }
        let query = cfg.query.render(pool);
        if query.trim().is_empty() && images.is_empty() {
            if messages.iter().all(|m| m.role == Role::System) {
                return Err(NodeError::invalid_input("agent query is empty"));
            }
        } else {
            let mut user = Message::user(query);
            user.content.extend(images);
            messages.push(user);
        }
        Ok(AgentState { messages, ..AgentState::default() })
    }

    pub(super) async fn execute(&self, ctx: NodeContext) -> NodeResult {
        let mut bound = self.bind_tools(&ctx).await?;
        let (tools, skill_catalog) = (std::mem::take(&mut bound.tools), std::mem::take(&mut bound.catalog));
        let model = model_for(&ctx, &self.config.model)?;
        // An earlier attempt of this execution was cut (a retry, a resumed
        // preempt): go on from its last turn. Newer than a resume state.
        let mut restarted = false;
        if let Some(saved) = ctx.checkpointed().and_then(|saved| match Self::restore_state(&bound, saved) {
            Ok(state) => Some(state),
            // From another version of this node: start over, as without checkpoints.
            Err(error) => {
                eprintln!("agent {}: checkpoint not read, the loop starts over: {}", ctx.node_id, error.message);
                ctx.progress("checkpoint_skipped", Value::from_json(json!({"error": error.message})));
                restarted = true;
                None
            }
        }) {
            let mut state = saved;
            ctx.progress("checkpoint_restored", Value::from_json(json!({"iteration": state.iteration})));
            self.settle_interrupted(&ctx, &mut state, &tools).await;
            // A start over whose approved calls ran in this attempt.
            if let Some(mark) = state.restart_next.take() {
                state.restart = Some(mark);
            }
            #[cfg(feature = "subagents")]
            if let Some(error) = state.children.stopped.take() {
                return Err(error);
            }
            if Self::must_pause(&state) {
                return self.pause(&state, &tools);
            }
            #[cfg(feature = "subagents")]
            if let Some(text) = state.children.handoff.take() {
                return Ok(finished(&ctx, state, text, &StopReason::Handoff));
            }
            return self.run_loop(&ctx, model, &tools, state).await;
        }
        let state = match &ctx.resume {
            Some(resume) => {
                let mut state = Self::restore_state(&bound, resume.state.clone())?;
                if restarted {
                    state.restart_next = Some(restart_mark(&ctx));
                }
                // Kept at once: a cut while children resume or approved calls run
                // goes on from here instead of from turn 1. Its pending calls ask
                // for approval again, and approved calls are marked started.
                Self::save(&ctx, &state);
                // Children that waited go on first, each where it stopped.
                #[cfg(feature = "subagents")]
                if let Some(config) = &self.subagents
                    && !state.children.paused.is_empty()
                {
                    let mut children = std::mem::take(&mut state.children);
                    let done = config.resume(&ctx, &mut children).await;
                    if let Some(error) = children.stopped.take() {
                        return Err(error);
                    }
                    state.children = children;
                    self.record_children(&ctx, &mut state, &tools, done);
                }
                let undecided = self.apply_decisions(&ctx, &mut state, &tools, resume.input.as_ref()).await;
                // Started over from the paused state: the approved calls kept their
                // keys, the turns from here on get new ones.
                if let Some(mark) = state.restart_next.take() {
                    state.restart = Some(mark);
                }
                #[cfg(feature = "subagents")]
                if let Some(error) = state.children.stopped.take() {
                    return Err(error);
                }
                if !undecided.is_empty() {
                    state.pending = undecided;
                }
                // With the decisions and the children's results in it: a cut from
                // here on goes on from this state, not from the one paused.
                Self::save(&ctx, &state);
                if Self::must_pause(&state) {
                    return self.pause(&state, &tools);
                }
                // A handoff child that finished on resume answers now: no model turn first.
                #[cfg(feature = "subagents")]
                if let Some(text) = state.children.handoff.take() {
                    return Ok(finished(&ctx, state, text, &StopReason::Handoff));
                }
                state
            }
            None => {
                #[cfg(feature = "learning")]
                let notes = self.lesson_notes(&ctx).await?;
                #[cfg(not(feature = "learning"))]
                let notes = String::new();
                #[cfg(feature = "vision-preparer")]
                let images = self.config.vision.prepared_image_parts(&ctx).await?;
                #[cfg(not(feature = "vision-preparer"))]
                let images = self.config.vision.image_parts_for(&ctx)?;
                #[allow(unused_mut)]
                let mut state = self.initial_state(&ctx, &[&skill_catalog, &notes], images)?;
                if restarted {
                    state.restart = Some(restart_mark(&ctx));
                }
                #[cfg(all(feature = "skills", feature = "learning"))]
                {
                    state.has_notes = !notes.is_empty();
                }
                #[cfg(feature = "memory")]
                if bound.memory.is_attached() {
                    if self.memory.as_ref().is_some_and(crate::memory::LongTermMemory::recalls) {
                        bound.memory.recall_into(&ctx, &mut state.messages).await?;
                    }
                    state.memory = bound.memory.clone();
                    state.memory.read_all(&state.messages);
                }
                state
            }
        };
        self.run_loop(&ctx, model, &tools, state).await
    }

    /// The agent loop from `state` on: model turns and tool turns until an answer.
    async fn run_loop(
        &self,
        ctx: &NodeContext,
        model: Arc<dyn ChatModel>,
        tools: &[BoundTool],
        mut state: AgentState,
    ) -> NodeResult {
        let (final_text, stop) = loop {
            state.iteration += 1;
            // Nothing left: no answer is affordable, the run stops here.
            ctx.check_budget()?;
            // A budget that does not afford another tool turn and the answer
            // after it gets one more turn without tools: an answer from what
            // the agent has.
            let mut budget_low = !tools.is_empty() && !Self::budget_affords_another_turn(ctx, &state);
            if budget_low {
                ctx.progress("budget", Value::from_json(json!({"iteration": state.iteration, "final_turn": true})));
            }
            // The step's own limits: its budget, and the tool calls it may make.
            let step_low = !tools.is_empty() && !budget_low && !self.step_budget_affords_another_turn(&state);
            if step_low {
                ctx.progress(
                    "budget",
                    Value::from_json(json!({"iteration": state.iteration, "final_turn": true, "step": true})),
                );
            }
            let calls_spent = !tools.is_empty() && self.tool_calls_left(&state) == Some(0);
            let mut offer = TurnTools {
                offered: !tools.is_empty(),
                final_turn: state.iteration >= self.config.max_iterations || budget_low || step_low || calls_spent,
                answer_for_budget: budget_low,
            };
            let mut turn = match self.model_turn(ctx, model.as_ref(), &mut state, tools, offer).await {
                // The budget affords an answer but not a tool call: answer from what the agent has.
                Err(error) if error.kind == crate::nodes::common::BUDGET_ANSWER_ONLY => {
                    budget_low = true;
                    offer.final_turn = true;
                    offer.answer_for_budget = true;
                    ctx.progress("budget", Value::from_json(json!({"iteration": state.iteration, "final_turn": true})));
                    self.model_turn(ctx, model.as_ref(), &mut state, tools, offer).await?
                }
                turn => turn?,
            };
            if offer.callable() && turn.response.tool_calls.is_empty() {
                read_calls_written_as_text(&mut turn, &state, tools);
            }
            if !offer.callable() || turn.response.tool_calls.is_empty() {
                let (text, stop) = self.answer_turn(ctx, &mut state, turn, offer);
                let stop = match stop {
                    StopReason::MaxIterations if budget_low || step_low => StopReason::Budget,
                    StopReason::MaxIterations if calls_spent => StopReason::MaxToolCalls,
                    other => other,
                };
                break (text, stop);
            }
            self.tool_turn(ctx, &mut state, tools, turn).await;
            #[cfg(feature = "subagents")]
            if let Some(error) = state.children.stopped.take() {
                return Err(error);
            }
            if Self::must_pause(&state) {
                return self.pause(&state, tools);
            }
            // A handoff: the child answered for this agent.
            #[cfg(feature = "subagents")]
            if let Some(text) = state.children.handoff.take() {
                break (text, StopReason::Handoff);
            }
        };
        Ok(finished(ctx, state, final_text, &stop))
    }
}
