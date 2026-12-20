//! Tool calls: which of a turn's calls run, running them, and recording their results.

use std::borrow::Cow;

use graphrt_core::NodeContext;
use graphrt_core::redact::redact_secrets;
#[cfg(feature = "skills")]
use graphrt_core::skill::LOAD_SKILL_TOOL;
#[cfg(feature = "tool-files")]
use graphrt_core::tool::collect_files;
use graphrt_core::tool::{ToolCallContext, ToolImage, ToolOutput, check_images};
use graphrt_core::value::Value;
use serde_json::{Value as Json, json};

use crate::nodes::tool_call_repair;
use crate::types::{Message, ToolCall};

use super::AgentNode;
use super::state::{AgentState, ToolLogEntry};
use super::tools::{BoundTool, bound_tool};

/// A tool result after [`AgentNode::visible_result`]: safe to show to the model and the host.
struct VisibleResult {
    pub(super) text: String,
    pub(super) images: Vec<ToolImage>,
    /// UI blocks the tool returned in its data; never sent to the model.
    pub(super) ui: Vec<Json>,
    /// Files the tool returned in its data; never sent to the model.
    #[cfg(feature = "tool-files")]
    pub(super) files: Vec<Json>,
    pub(super) is_error: bool,
}

/// Append a visible tool result to the conversation and the log.
fn push_result(state: &mut AgentState, tools: &[BoundTool], call: &ToolCall, result: VisibleResult) {
    let bound = bound_tool(tools, call);
    // Read now, before a trim can replace it: where a later note came from depends on it.
    #[cfg(feature = "memory")]
    state.memory.read_result(bound.is_some_and(|b| b.provider == crate::memory::MEMORY_PROVIDER), &result.text);
    #[allow(unused_mut)]
    let mut shown = result.text.clone();
    #[cfg(feature = "skills")]
    if !result.is_error
        && let Some(skill) = loaded_skill(bound, call)
    {
        // The skill is the newest text the model reads, and a model then tends to
        // follow it alone. The notes in the system message are named again.
        #[cfg(feature = "learning")]
        if state.has_notes {
            shown.push_str(NOTES_STILL_APPLY);
        }
        if !state.loaded_skills.contains(&skill) {
            state.loaded_skills.push(skill);
        }
    }
    state.messages.push(Message::tool_with_images(call.id.clone(), shown, result.images.iter().map(ToolImage::to_url)));
    state.log.push(ToolLogEntry {
        id: call.id.clone(),
        name: call.name.clone(),
        provider: bound.map(|b| b.provider.clone()).unwrap_or_default(),
        tool: bound.map(|b| b.name.clone()).unwrap_or_default(),
        arguments: log_arguments(call, tools),
        result: result.text,
        is_error: result.is_error,
        images: result.images.len(),
        ui: result.ui,
        #[cfg(feature = "tool-files")]
        files: result.files,
    });
}

/// Follows the content of a loaded skill when the run also reads learned notes.
/// Without it a model that has just read a skill follows the skill alone: measured
/// with a small hosted model, an approved note was followed in 3 of 12 runs, and in
/// 12 of 12 with this sentence, the skill's own steps kept in both.
#[cfg(all(feature = "skills", feature = "learning"))]
pub(super) const NOTES_STILL_APPLY: &str = "\nThis skill adds to your instructions and does not replace them: the learned notes in \
your instructions still apply. Keep every step of the skill, including how it says to end the reply.";

/// The skill a call loads: the `name` argument of the skill tool `load_skill`.
/// Only the skill tools bound by [`AgentNode::attach_skills`] count, never a
/// registry provider that happens to use the same names.
#[cfg(feature = "skills")]
fn loaded_skill(bound: Option<&BoundTool>, call: &ToolCall) -> Option<String> {
    bound.filter(|tool| tool.skill_tool && tool.name == LOAD_SKILL_TOOL)?;
    let arguments = call.arguments_json().ok()?;
    arguments.get("name").and_then(Json::as_str).map(str::to_owned)
}

/// The files in a tool's structured result, as JSON for the saved loop state.
/// A failed tool produced nothing the person should be handed.
#[cfg(feature = "tool-files")]
fn returned_files(data: &Value, is_error: bool) -> Vec<Json> {
    if is_error {
        return Vec::new();
    }
    collect_files(data).into_iter().map(|file| Value::File(file).to_json()).collect()
}

/// Arguments as shown in logs and approval requests: the parsed object, or the
/// raw text when it is not valid JSON (so nothing is hidden from the reader),
/// with the tool's context values masked.
pub(super) fn log_arguments(call: &ToolCall, tools: &[BoundTool]) -> Json {
    let mut arguments = match call.arguments_json() {
        Ok(map) => Json::Object(map),
        Err(_) => Json::String(call.arguments.clone()),
    };
    if let Some(tool) = bound_tool(tools, call)
        && !tool.context().is_empty()
    {
        scrub_json(&mut arguments, tool.context());
    }
    arguments
}

/// `text` with every value of `context` masked. Borrows when there is nothing to mask.
fn scrub_context<'a>(text: &'a str, context: &ToolCallContext) -> Cow<'a, str> {
    if context.is_empty() {
        return Cow::Borrowed(text);
    }
    let values: Vec<&str> = context.secrets.values().map(String::as_str).collect();
    redact_secrets(text, &values)
}

/// Mask the values of `context` in every string of `value`.
fn scrub_json(value: &mut Json, context: &ToolCallContext) {
    match value {
        Json::String(text) => {
            if let Cow::Owned(scrubbed) = scrub_context(text, context) {
                *text = scrubbed;
            }
        }
        Json::Array(items) => items.iter_mut().for_each(|item| scrub_json(item, context)),
        Json::Object(map) => map.values_mut().for_each(|item| scrub_json(item, context)),
        _ => {}
    }
}

/// Run one call. `key` is the node execution's idempotency key with the turn:
/// the call gets `<key>:<call id>`, the same for every attempt of the call.
/// A priced tool learns what the run's cost budget leaves.
async fn call_tool(ctx: &NodeContext, tools: &[BoundTool], call: &ToolCall, key: &str) -> ToolOutput {
    let Some(tool) = bound_tool(tools, call) else {
        return ToolOutput::error(format!("error: unknown tool `{}`", call.name));
    };
    let arguments = match call.arguments_json() {
        Ok(map) => Json::Object(map),
        Err(e) => return ToolOutput::error(format!("error: {e}")),
    };
    let mut context = tool.context().clone();
    context.idempotency_key = Some(format!("{key}:{}", call.id));
    context.remaining_cost_micros = ctx.budget().and_then(graphrt_core::budget::RunBudget::remaining_cost_micros);
    match tool.runtime.call(&tool.name, arguments, &context).await {
        Ok(output) => output,
        Err(e) => ToolOutput::error(format!("error: {e}")),
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    if max_chars == 0 || text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n[truncated]");
    out
}

impl AgentNode {
    /// Tool calls `max_tool_calls` still allows in this run of the node (`None`: no limit).
    pub(super) fn tool_calls_left(&self, state: &AgentState) -> Option<usize> {
        self.config.max_tool_calls.map(|limit| limit.saturating_sub(state.tool_calls))
    }

    /// The calls that can run. Calls past `max_tool_calls_per_turn` and calls
    /// with malformed arguments get an error result for the model instead.
    pub(super) fn runnable_calls(
        &self,
        state: &mut AgentState,
        tools: &[BoundTool],
        mut calls: Vec<ToolCall>,
    ) -> Vec<ToolCall> {
        if let Some(limit) = self.config.max_tool_calls_per_turn
            && calls.len() > limit
        {
            for call in calls.split_off(limit) {
                self.record(state, tools, &call, ToolOutput::error("rejected: too many tool calls in one turn"));
            }
        }
        if let Some(left) = self.tool_calls_left(state)
            && calls.len() > left
        {
            for call in calls.split_off(left) {
                let message = "rejected: this step's limit of tool calls is reached; answer from the results you have";
                self.record(state, tools, &call, ToolOutput::error(message));
            }
        }
        state.tool_calls = state.tool_calls.saturating_add(calls.len());
        let mut runnable = Vec::with_capacity(calls.len());
        for call in calls {
            // Never offered in this run so far: the model was not shown this
            // tool, so the call did not come from its tool list.
            if bound_tool(tools, &call).is_some_and(|tool| !tool.offered(state)) {
                let message = "error: this tool belongs to a skill that is not loaded. Load the skill first.";
                self.record(state, tools, &call, ToolOutput::error(message));
                continue;
            }
            match call.arguments_json() {
                Ok(arguments) => {
                    let mut call = call;
                    let Some(tool) = bound_tool(tools, &call) else {
                        runnable.push(call);
                        continue;
                    };
                    // Arguments in the type the tool's schema asks for ("400" for an integer).
                    let fitted = tool_call_repair::fit_to_schema(Json::Object(arguments), &tool.spec.parameters);
                    call.arguments = fitted.to_string();
                    let missing = match &fitted {
                        Json::Object(fitted) => tool_call_repair::missing_required(fitted, &tool.spec.parameters),
                        _ => Vec::new(),
                    };
                    // A required argument left out: the model is asked once to call again with it.
                    if !missing.is_empty() && !state.reasked.contains(&call.name) {
                        state.reasked.push(call.name.clone());
                        let message = format!(
                            "error: this call leaves out {} it needs: {}. Call `{}` again with every required argument.",
                            if missing.len() == 1 { "an argument" } else { "arguments" },
                            missing.join(", "),
                            call.name
                        );
                        self.record(state, tools, &call, ToolOutput::error(message));
                        continue;
                    }
                    runnable.push(call);
                }
                Err(e) => {
                    let message = format!("error: {e}. Call the tool again with a valid JSON object.");
                    self.record(state, tools, &call, ToolOutput::error(message));
                }
            }
        }
        runnable
    }

    /// A tool result as the model, the `tool_calls` output and the captured
    /// `tool_result` progress all see it: the tool's context masked, cut to
    /// `max_tool_output_chars`, and a note in place of images that fail
    /// [`check_images`].
    ///
    /// A tool may echo its context (e.g. an upstream error repeating the JWT):
    /// the model, the outputs and the progress events must never see it. Masking
    /// comes first so a cut through the secret cannot leave its prefix behind.
    /// Every consumer takes the text from here, so none can skip the masking.
    fn visible_result(&self, tools: &[BoundTool], call: &ToolCall, output: ToolOutput) -> VisibleResult {
        let bound = bound_tool(tools, call);
        let scrubbed = bound.map_or(Cow::Borrowed(output.text.as_str()), |b| scrub_context(&output.text, b.context()));
        let mut text = truncate(&scrubbed, self.config.max_tool_output_chars);
        let images = match check_images(&output.images) {
            Ok(()) => output.images,
            Err(e) => {
                let note = format!("[images dropped: {e}]");
                text = if text.is_empty() { note } else { format!("{text}\n{note}") };
                Vec::new()
            }
        };
        // A failed tool shows nothing: its data is no answer the person should see.
        let ui = if output.is_error {
            Vec::new()
        } else {
            graphrt_core::ui::collect_ui_blocks(&output.data).iter().map(Value::to_json).collect()
        };
        VisibleResult {
            text,
            images,
            ui,
            #[cfg(feature = "tool-files")]
            files: returned_files(&output.data, output.is_error),
            is_error: output.is_error,
        }
    }

    /// Append a tool result to the conversation and the log.
    pub(super) fn record(&self, state: &mut AgentState, tools: &[BoundTool], call: &ToolCall, output: ToolOutput) {
        let result = self.visible_result(tools, call, output);
        push_result(state, tools, call, result);
    }

    pub(super) async fn run_calls(
        &self,
        ctx: &NodeContext,
        state: &mut AgentState,
        tools: &[BoundTool],
        calls: Vec<ToolCall>,
    ) {
        if calls.is_empty() {
            return;
        }
        // The turn is kept with the calls that run now marked as started and
        // the others queued: an attempt cut while they run knows which
        // outcomes it does not know, and runs what never started.
        state.queued.clone_from(&calls);
        // What the model read before these calls decides where a saved note came from.
        #[cfg(feature = "memory")]
        state.memory.observe(&state.messages, &calls);
        for call in &calls {
            ctx.progress(
                "tool_call",
                Value::from_json(json!({"id": call.id, "name": call.name, "arguments": log_arguments(call, tools)})),
            );
        }
        // The same for every attempt of a call, different for every other call:
        // the turn is in it because providers number calls per turn.
        let key = match &state.restart {
            None => format!("{}:{}", ctx.idempotency_key(), state.iteration),
            Some(mark) => format!("{}:r{mark}.{}", ctx.idempotency_key(), state.iteration),
        };
        #[cfg(feature = "subagents")]
        let (children, calls): (Vec<ToolCall>, Vec<ToolCall>) = match &self.subagents {
            Some(_) => calls.into_iter().partition(|call| {
                bound_tool(tools, call).is_some_and(|b| b.provider == crate::subagents::SUBAGENT_PROVIDER)
            }),
            None => (Vec::new(), calls),
        };
        if self.config.parallel_tool_calls {
            Self::start_calls(ctx, state, &calls);
            let outputs = futures::future::join_all(calls.iter().map(|c| call_tool(ctx, tools, c, &key))).await;
            self.finish_calls(ctx, state, tools, &calls, outputs);
        } else {
            // One after another: each result is kept as soon as it is in.
            for call in calls {
                Self::start_calls(ctx, state, std::slice::from_ref(&call));
                let output = call_tool(ctx, tools, &call, &key).await;
                self.finish_calls(ctx, state, tools, std::slice::from_ref(&call), vec![output]);
            }
        }
        #[cfg(feature = "subagents")]
        if let Some(config) = &self.subagents
            && !children.is_empty()
        {
            let with_workflow: Vec<(ToolCall, String)> = children
                .iter()
                .map(|call| (call.clone(), bound_tool(tools, call).map(|b| b.name.clone()).unwrap_or_default()))
                .collect();
            Self::start_calls(ctx, state, &children);
            let mut child_state = std::mem::take(&mut state.children);
            let done = config.run(ctx, &mut child_state, with_workflow).await;
            state.children = child_state;
            // A child that paused waits in `state.children`, not in `started`.
            state.started.retain(|started| !children.iter().any(|c| c.id == started.id));
            self.record_children(ctx, state, tools, done);
        }
        #[cfg(feature = "memory")]
        state.memory.flush_events(ctx);
        state.started.clear();
        state.queued.clear();
        Self::save(ctx, state);
    }

    /// Move `calls` from the queue to the started calls, and keep the turn.
    fn start_calls(ctx: &NodeContext, state: &mut AgentState, calls: &[ToolCall]) {
        state.queued.retain(|queued| !calls.iter().any(|c| c.id == queued.id));
        state.started.extend(calls.iter().cloned());
        Self::save(ctx, state);
    }

    /// Record the results of `calls` and keep the turn without them in `started`.
    fn finish_calls(
        &self,
        ctx: &NodeContext,
        state: &mut AgentState,
        tools: &[BoundTool],
        calls: &[ToolCall],
        outputs: Vec<ToolOutput>,
    ) {
        self.record_outputs(ctx, state, tools, calls, outputs);
        state.started.retain(|started| !calls.iter().any(|c| c.id == started.id));
        Self::save(ctx, state);
    }

    /// Show the results of `calls` to the host and add them to the conversation.
    fn record_outputs(
        &self,
        ctx: &NodeContext,
        state: &mut AgentState,
        tools: &[BoundTool],
        calls: &[ToolCall],
        outputs: Vec<ToolOutput>,
    ) {
        let capture = ctx.captures_content();
        for (call, output) in calls.iter().zip(outputs) {
            // What a priced tool cost: a charge past the limit stops the run.
            if output.cost_micros > 0 {
                let _limit_reached = ctx.charge(&graphrt_core::event::Usage::default(), output.cost_micros).is_err();
                // The step's own budget counts what its tools cost too.
                state.cost_micros = state.cost_micros.saturating_add(output.cost_micros);
            }
            // A call the run's budget does not afford stops the run, as a model call would.
            #[cfg(feature = "image-prices")]
            if output.is_limit_exceeded()
                && let Some(budget) = ctx.budget()
            {
                let _stopped = budget.refuse(output.text.clone());
            }
            // The tool's own image count, including images the result drops.
            let offered_images = output.images.len();
            let result = self.visible_result(tools, call, output);
            let mut data =
                json!({"id": call.id, "name": call.name, "is_error": result.is_error, "images": offered_images});
            if capture && let Some(fields) = data.as_object_mut() {
                fields.insert("result".to_owned(), Json::String(result.text.clone()));
            }
            ctx.progress("tool_result", Value::from_json(data));
            push_result(state, tools, call, result);
        }
    }

    /// Add the results of children that finished on resume.
    #[cfg(feature = "subagents")]
    pub(super) fn record_children(
        &self,
        ctx: &NodeContext,
        state: &mut AgentState,
        tools: &[BoundTool],
        done: Vec<crate::subagents::Done>,
    ) {
        let (calls, outputs): (Vec<ToolCall>, Vec<ToolOutput>) = done
            .into_iter()
            .filter_map(|d| match d {
                crate::subagents::Done::Result(call, output) => Some((call, output)),
                crate::subagents::Done::Paused => None,
            })
            .unzip();
        self.record_outputs(ctx, state, tools, &calls, outputs);
    }
}
