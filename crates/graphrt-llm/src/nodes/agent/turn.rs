//! One turn of the loop: the model call, its streaming, and the answer or the tool calls it ends in.

use graphrt_core::event::Usage;
use graphrt_core::tool::ToolSpec;
use graphrt_core::value::Value;
use graphrt_core::{NodeContext, NodeError};
use serde_json::{Value as Json, json};

use crate::nodes::common::{FinishCheck, ModelConfig, StreamField, StreamMode, check_finish, invoke};
use crate::nodes::tool_call_repair;
use crate::types::{
    ChatDelta, ChatModel, ChatRequest, ChatResponse, ContentPart, FinishReason, Message, Role, ToolCall, ToolChoice,
    collect,
};

use super::AgentNode;
#[cfg(feature = "context")]
use super::log::pinned_results;
use super::state::{AgentState, StopReason, Turn, TurnTools};
use super::tools::BoundTool;

/// Streamed between a preamble and the text that follows it in a later turn.
const PREAMBLE_SEPARATOR: &str = "\n\n";

/// The assistant message of a tool turn as it is kept in the history. Malformed
/// arguments are never replayed to the provider: the history keeps `{}` and
/// the tool result explains the problem to the model.
fn replayable_message(response: &ChatResponse) -> Message {
    let mut assistant = response.to_message();
    for call in &mut assistant.tool_calls {
        if call.arguments_json().is_err() {
            call.arguments = "{}".to_owned();
        }
    }
    assistant
}

/// What `now` holds beyond `before`.
fn usage_since(now: &Usage, before: &Usage) -> Usage {
    Usage {
        prompt_tokens: now.prompt_tokens.saturating_sub(before.prompt_tokens),
        completion_tokens: now.completion_tokens.saturating_sub(before.completion_tokens),
        total_tokens: now.total_tokens.saturating_sub(before.total_tokens),
        cost_micros: 0,
        ..Default::default()
    }
}

/// A turn without tool calls whose text holds calls written out as JSON (a small model's
/// `{"name": "resize", "parameters": {...}}`) gets those calls, when they name offered tools;
/// one that holds a call written as a command (`resize --max-width 400 uploads/a.png`) gets
/// that call, when the command's name and every argument are the tool's own.
/// Text not yet streamed loses the written calls; text already shown stays as it was.
pub(super) fn read_calls_written_as_text(turn: &mut Turn, state: &AgentState, tools: &[BoundTool]) {
    let offered: Vec<&str> =
        tools.iter().filter(|tool| tool.offered(state)).map(|tool| tool.exposed.as_str()).collect();
    let prefix = format!("text_call_{}_", state.iteration);
    let written = tool_call_repair::calls_written_as_text(&turn.response.text, &offered, &prefix).or_else(|| {
        let schemas: Vec<(&str, &Json)> = tools
            .iter()
            .filter(|tool| tool.offered(state))
            .map(|tool| (tool.exposed.as_str(), &tool.spec.parameters))
            .collect();
        tool_call_repair::command_written_as_text(&turn.response.text, &schemas, &prefix)
            .map(|(call, rest)| (vec![call], rest))
    });
    let Some((calls, rest)) = written else {
        return;
    };
    if turn.streamed == 0 {
        turn.response.text = rest;
    }
    turn.response.tool_calls = calls;
}

/// How one model turn streams.
#[derive(Clone, Copy, Debug)]
struct TurnPlan {
    /// Stream text and reasoning as they arrive (otherwise nothing is streamed).
    pub(super) live: bool,
    /// Stop streaming text at the turn's first tool-call fragment.
    stop_at_tool_call: bool,
    /// Earlier turns streamed text: send [`PREAMBLE_SEPARATOR`] before this turn's first text.
    separate: bool,
}

/// Run one turn. Returns the response and how many leading bytes of its text
/// were streamed on field `text` (always whole deltas, so a char boundary).
/// Deltas are moved into chunks, never copied.
async fn stream_turn(
    ctx: &NodeContext,
    model: &dyn ChatModel,
    request: ChatRequest,
    plan: TurnPlan,
) -> Result<(ChatResponse, usize), NodeError> {
    if !plan.live {
        return Ok((invoke(ctx, model, request, StreamMode::Off).await?, 0));
    }
    let stream = model.chat(request).await?;
    let mut streamed = 0;
    let mut text_closed = false;
    let mut separator_pending = plan.separate;
    let response = collect(stream, |delta| match delta {
        ChatDelta::ToolCall { .. } => text_closed |= plan.stop_at_tool_call,
        ChatDelta::Text(text) if !text.is_empty() && !text_closed => {
            if std::mem::take(&mut separator_pending) {
                ctx.chunk_shared(StreamField::Text.shared(), PREAMBLE_SEPARATOR);
            }
            streamed += text.len();
            ctx.chunk_shared(StreamField::Text.shared(), text);
        }
        ChatDelta::Reasoning(text) if !text.is_empty() => ctx.chunk_shared(StreamField::Reasoning.shared(), text),
        ChatDelta::Failover(report) => crate::nodes::common::report_failover(ctx, &report),
        _ => {}
    })
    .await?;
    Ok((response, streamed))
}

/// Append the streamed part of a tool-calling turn's text to the answer,
/// mirroring what [`stream_turn`] sent (separator included).
fn commit_preamble(answer: &mut String, text: &str, streamed: usize) {
    let Some(preamble) = text.get(..streamed).filter(|p| !p.is_empty()) else { return };
    if !answer.is_empty() {
        answer.push_str(PREAMBLE_SEPARATOR);
    }
    answer.push_str(preamble);
}

/// The `text` output: streamed preambles, then the final turn's text (which
/// is always streamed whole). Without preambles the final text is moved as is.
fn final_answer(mut answer: String, text: String, streamed: usize) -> String {
    if answer.is_empty() {
        return text;
    }
    commit_preamble(&mut answer, &text, streamed);
    answer
}

/// Replace the images of all but the last `keep` image-bearing tool results
/// with a text placeholder, so a screenshot loop does not resend every
/// screenshot on every turn.
fn prune_tool_images(messages: &mut [Message], keep: usize) {
    let mut seen = 0;
    for message in messages.iter_mut().rev().filter(|m| m.role == Role::Tool) {
        let count = message.images().count();
        if count == 0 {
            continue;
        }
        seen += 1;
        if seen <= keep {
            continue;
        }
        let note = if count == 1 {
            "[1 image removed from history]".to_owned()
        } else {
            format!("[{count} images removed from history]")
        };
        let text = message.text();
        let text = if text.is_empty() { note } else { format!("{text}\n{note}") };
        message.content = vec![ContentPart::Text { text }];
    }
}

impl AgentNode {
    /// The cost of `usage` in micro units at the price the providers file
    /// gives this agent's model, 0 without one.
    /// `model`: the model that answered the turn (a fallback after a failover).
    fn cost_at(&self, ctx: &NodeContext, state: &mut AgentState, model: &ModelConfig, usage: &Usage) -> u64 {
        crate::nodes::common::price_of(ctx, model, usage).unwrap_or_else(|| {
            if !state.price_reported {
                state.price_reported = crate::nodes::common::report_missing_price(ctx, model);
            }
            0
        })
    }

    /// Whether the run's budget affords another tool turn like the last one
    /// and the answer after it (two such turns).
    pub(super) fn budget_affords_another_turn(ctx: &NodeContext, state: &AgentState) -> bool {
        let Some(budget) = ctx.budget() else { return true };
        let tokens = budget.remaining_tokens().is_none_or(|left| left > state.last_turn_tokens.saturating_mul(2));
        let cost = budget.remaining_cost_micros().is_none_or(|left| left > state.last_turn_cost.saturating_mul(2));
        tokens && cost
    }

    /// Whether the step's own `budget` affords another tool turn like the last one and the
    /// answer after it (true without one). A cost limit with a model that has no price does
    /// not, once a turn was made.
    pub(super) fn step_budget_affords_another_turn(&self, state: &AgentState) -> bool {
        let Some(budget) = self.config.budget else { return true };
        let spent_tokens = state.usage.billable_tokens();
        let tokens = budget
            .max_total_tokens
            .is_none_or(|limit| limit.saturating_sub(spent_tokens) > state.last_turn_tokens.saturating_mul(2));
        let unpriced =
            state.price_reported || (state.iteration > 1 && state.last_turn_cost == 0 && state.cost_micros == 0);
        let cost = budget.max_cost_micros.is_none_or(|limit| {
            !unpriced && limit.saturating_sub(state.cost_micros) > state.last_turn_cost.saturating_mul(2)
        });
        tokens && cost
    }

    /// Ask the model for the next turn (streaming per `stream_tool_turns`) and
    /// add its usage to the state.
    pub(super) async fn model_turn(
        &self,
        ctx: &NodeContext,
        model: &dyn ChatModel,
        state: &mut AgentState,
        tools: &[BoundTool],
        offer: TurnTools,
    ) -> Result<Turn, NodeError> {
        let cfg = &self.config;
        // Before anything of this turn is sent, a summary of the context too: the result of a
        // tool is checked before a model reads it.
        #[cfg(feature = "pii-guard")]
        if let Some(finding) = cfg.pii_guard.check(&state.messages)?
            && !state.pii_findings.contains(&finding)
        {
            state.pii_findings.push(finding);
        }
        // Everything this turn spends (a context summary too) is charged with it.
        let usage_before = state.usage;
        if let Some(keep) = cfg.keep_tool_images {
            prune_tool_images(&mut state.messages, keep);
        }
        // Tools stay declared on the final turn: the history may contain tool calls,
        // which providers only accept alongside tool definitions.
        // A tool granted through a skill appears once that skill was loaded.
        let specs: Vec<ToolSpec> = if offer.offered {
            tools.iter().filter(|t| t.offered(state)).map(|t| t.spec.clone()).collect()
        } else {
            Vec::new()
        };
        // Whether the budget limited the turn's output below the node's own limit.
        let capped = std::sync::atomic::AtomicBool::new(false);
        let request = |messages: Vec<Message>, tools: Vec<ToolSpec>| -> Result<ChatRequest, NodeError> {
            // The forced final turn says so in words too: the tool results are what the model has.
            let messages = if offer.offered && offer.final_turn {
                crate::nodes::common::final_turn_messages(messages)
            } else {
                messages
            };
            let mut request = cfg.model.request(messages, &ctx.pool)?;
            if offer.offered {
                request.tools = tools;
                request.tool_choice = Some(if offer.callable() { ToolChoice::Auto } else { ToolChoice::None });
            }
            Ok(request)
        };
        ctx.progress(
            "agent_step",
            Value::from_json(json!({"iteration": state.iteration, "tools_enabled": offer.callable()})),
        );
        let plan = TurnPlan {
            live: cfg.stream_tool_turns || !offer.callable(),
            stop_at_tool_call: offer.callable(),
            separate: !state.answer.is_empty(),
        };
        #[cfg(not(feature = "context"))]
        let ((response, streamed), held) = {
            // Fitted to the run's budget, holding what it may cost until it is charged. A turn
            // that offers tools falls back to an answer when only the tool call does not fit.
            let mut turn = request(state.messages.clone(), specs)?;
            let (was_capped, held) = crate::nodes::common::fit_and_hold!(ctx, &cfg.model, &mut turn, offer.callable())?;
            capped.store(was_capped, std::sync::atomic::Ordering::Relaxed);
            (stream_turn(ctx, model, turn, plan).await?, held)
        };
        // What the turn holds of the run's budget (a trimmed retry holds again).
        #[cfg(feature = "context")]
        let mut held = crate::nodes::common::CallHold::default();
        #[cfg(feature = "context")]
        let outcome: Result<(ChatResponse, usize), NodeError> = 'turn: {
            // The fields of the state the guard reads and changes, borrowed apart.
            let AgentState { messages, context, usage, log, .. } = state;
            let shown = pinned_results(log, messages);
            let pinned: Vec<(&str, &str)> = shown.iter().map(|(id, text)| (*id, text.as_str())).collect();
            let scope = crate::context::Scope { pinned: &pinned, tail: 0 };
            let mut guard = self.context.session(ctx, model, &cfg.model, scope);
            loop {
                let estimate = match guard.fit(context, messages, &specs, usage).await {
                    Ok(estimate) => estimate,
                    Err(error) => break 'turn Err(error),
                };
                held = crate::nodes::common::CallHold::default();
                let mut turn = match request(context.request_messages(messages), specs.clone()) {
                    Ok(turn) => turn,
                    Err(error) => break 'turn Err(error),
                };
                // Fitted to the run's budget, holding what it may cost until it is charged. A turn
                // that offers tools falls back to an answer when only the tool call does not fit.
                match crate::nodes::common::fit_and_hold!(ctx, &cfg.model, &mut turn, offer.callable()) {
                    Ok((was_capped, hold)) => {
                        capped.store(was_capped, std::sync::atomic::Ordering::Relaxed);
                        held = hold;
                    }
                    Err(error) => break 'turn Err(error),
                }
                match stream_turn(ctx, model, turn, plan).await {
                    Ok(done) => {
                        guard.observe(context, estimate, &done.0.usage);
                        break 'turn Ok(done);
                    }
                    // A turn the provider refused for its size is trimmed and sent
                    // once more. Any other error, and a second refusal, end the turn.
                    Err(error) => {
                        if let Err(error) = guard.refused(context, messages, &specs, error, usage).await {
                            break 'turn Err(error);
                        }
                    }
                }
            }
        };
        #[cfg(feature = "context")]
        let (response, streamed) = match outcome {
            Ok(done) => done,
            Err(error) => {
                // A summary made for the turn was paid for, even when the turn failed.
                let spent = usage_since(&state.usage, &usage_before);
                if !spent.is_zero() {
                    // Past a limit the budget stops the run itself: the turn's own error is the answer.
                    let cost = self.cost_at(ctx, state, &self.config.model, &spent);
                    let _limit_reached = ctx.charge(&spent, cost).is_err();
                }
                return Err(error);
            }
        };
        state.usage.add(&response.usage);
        let spent = usage_since(&state.usage, &usage_before);
        let cost = self.cost_at(ctx, state, &crate::nodes::common::answered_by(&cfg.model, &response), &spent);
        state.last_turn_tokens = spent.billable_tokens();
        state.last_turn_cost = cost;
        state.cost_micros = state.cost_micros.saturating_add(cost);
        #[cfg(feature = "parallel-budget")]
        if let Some(budget) = ctx.budget() {
            budget.note_call(spent.billable_tokens(), cost);
        }
        if offer.answer_for_budget {
            // The answer the budget asked for is kept, even when it passes the limit.
            ctx.charge_final(&spent, cost);
        } else {
            ctx.charge(&spent, cost)?;
        }
        crate::nodes::common::release(held);
        // A content-filtered or malformed turn is an error, never an empty "completed" answer.
        let finish = check_finish(&response)?;
        Ok(Turn {
            response,
            streamed,
            finish,
            live: plan.live,
            capped: capped.load(std::sync::atomic::Ordering::Relaxed),
        })
    }

    /// A turn without tool calls ends the loop: its text completes the answer.
    pub(super) fn answer_turn(
        &self,
        ctx: &NodeContext,
        state: &mut AgentState,
        mut turn: Turn,
        offer: TurnTools,
    ) -> (String, StopReason) {
        let response = turn.response;
        if !turn.live && !response.text.is_empty() {
            ctx.chunk_shared(StreamField::Text.shared(), response.text.clone());
            turn.streamed = response.text.len();
        }
        let stop = if response.finish_reason == Some(FinishReason::Length) {
            // Cut at the output the budget left: the budget ended it.
            if turn.capped { StopReason::Budget } else { StopReason::Length }
        } else if let FinishCheck::Unknown(reason) = turn.finish {
            StopReason::Unrecognized(reason)
        } else if offer.offered && offer.final_turn {
            StopReason::MaxIterations
        } else {
            StopReason::Completed
        };
        state.messages.push(Message::assistant(response.text.clone()));
        (final_answer(std::mem::take(&mut state.answer), response.text, turn.streamed), stop)
    }

    /// A turn with tool calls: keep its preamble, then reject, run or hold
    /// (in `state.pending`, for approval) each call.
    pub(super) async fn tool_turn(&self, ctx: &NodeContext, state: &mut AgentState, tools: &[BoundTool], turn: Turn) {
        let response = turn.response;
        if !response.text.trim().is_empty() {
            ctx.progress(
                "agent_thought",
                Value::from_json(
                    json!({"iteration": state.iteration, "text": response.text, "streamed": turn.streamed > 0}),
                ),
            );
        }
        commit_preamble(&mut state.answer, &response.text, turn.streamed);
        state.messages.push(replayable_message(&response));
        let runnable = self.runnable_calls(state, tools, response.tool_calls);
        let (gated, free): (Vec<ToolCall>, Vec<ToolCall>) =
            runnable.into_iter().partition(|c| self.call_needs_approval(tools, c));
        state.pending = gated;
        self.run_calls(ctx, state, tools, free).await;
    }
}
