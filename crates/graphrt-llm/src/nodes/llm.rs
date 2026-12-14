//! `llm` node: a single (streaming) model call.
//!
//! Outputs: `text`, `reasoning` (when present), `usage`, `finish_reason` and,
//! with structured output enabled, `structured_output`. Answer tokens stream
//! as chunks on field `text`, reasoning on field `reasoning`. With
//! `reasoning_format: separated`, `<think>` sections are streamed on
//! `reasoning` too, so the streamed text always equals the `text` output.
//!
//! `context_window` keeps the request inside the model's context window (see
//! [`crate::context`], cargo feature `context`): when the provider refuses it
//! for its size, the oldest history turns are removed and it is sent once
//! more. Only the history (`memory`) is ever removed: the messages of the
//! prompt template always stay.
//!
//! `revise` (cargo feature `revise`, see [`super::revise`]) checks the answer
//! and asks the model again, in the same conversation, while it has issues.
//!
//! Structured output is parsed from the answer and checked against the schema
//! (top-level type, required properties, property types); a mismatch is a
//! retryable `structured_output` error.

use std::sync::Arc;

use futures::future::BoxFuture;
use graphrt_core::dsl::NodeDoc;
use graphrt_core::node::{ConfigError, NodeResult, parse_config};
use graphrt_core::value::Value;
use graphrt_core::{Node, NodeContext, NodeError, NodeOutput, Selector};
use serde::Deserialize;
use serde_json::Value as Json;

use super::common::{
    ContextConfig, FinishCheck, MemoryConfig, ModelConfig, PromptTemplate, StreamMode, VisionConfig, build_messages,
    check_finish, extract_json_where, finish_reason_value, invoke, model_for, report_request_messages,
    split_think_tags, usage_value,
};
use super::schema;
use crate::types::{ChatResponse, ResponseFormat};

/// How `<think>` tags inside the answer are treated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ReasoningFormat {
    /// Keep tags in `text` as produced.
    #[default]
    Tagged,
    /// Move tagged reasoning into `reasoning`.
    Separated,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct StructuredOutput {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    schema: Option<Json>,
}

/// Configuration of the `llm` node.
#[derive(Clone, Debug, Deserialize)]
pub struct LlmConfig {
    pub model: ModelConfig,
    #[serde(default)]
    pub prompt_template: PromptTemplate,
    #[serde(default)]
    pub context: ContextConfig,
    #[serde(default)]
    pub vision: VisionConfig,
    #[serde(default)]
    pub memory: Option<MemoryConfig>,
    #[serde(default)]
    structured_output: Option<StructuredOutput>,
    #[serde(default, alias = "structured_output_switch_on")]
    structured_output_enabled: Option<bool>,
    #[serde(default)]
    pub reasoning_format: ReasoningFormat,
    /// What happens when the request outgrows the model's context window:
    /// `auto` (the default), `summarize`, `off` or a mapping (see
    /// [`crate::context`]). Needs the cargo feature `context`.
    #[serde(default)]
    pub context_window: Option<Json>,
    /// Checks the answer against its sources before it leaves the node (see
    /// [`super::grounding`]). Answers are not streamed while it is on.
    #[serde(default)]
    pub grounding: Option<super::grounding::GroundingConfig>,
    /// Checks what the model is sent for personal data (see [`super::pii_guard`]).
    #[cfg(feature = "pii-guard")]
    #[serde(default)]
    pub pii_guard: super::pii_guard::PiiGuard,
    /// Asks the model again while the answer has issues (see [`super::revise`],
    /// cargo feature `revise`; builds without it report the key as unknown).
    #[cfg(feature = "revise")]
    #[serde(default)]
    pub revise: Option<Json>,
}

impl LlmConfig {
    /// JSON Schema for structured output, when enabled.
    fn output_schema(&self) -> Option<Json> {
        let so = self.structured_output.as_ref()?;
        let enabled = self.structured_output_enabled.or(so.enabled).unwrap_or(true);
        if !enabled {
            return None;
        }
        let schema = so.schema.clone()?;
        // Accept both `{schema: {...}}` and a bare schema.
        match schema.get("schema") {
            Some(inner) if inner.is_object() => Some(inner.clone()),
            _ => Some(schema),
        }
    }
}

/// The `llm` node.
#[derive(Debug)]
pub struct LlmNode {
    config: LlmConfig,
    schema: Option<Json>,
    /// `model` and `provider` metadata, built once instead of per run (a call that failed
    /// over names the fallback that answered instead).
    model_name: Value,
    provider: Value,
    /// Parsed `context_window`.
    #[cfg(feature = "context")]
    context: crate::context::ContextWindow,
    /// Parsed `revise`.
    #[cfg(feature = "revise")]
    revise: Option<super::revise::Revise>,
}

impl LlmNode {
    pub fn from_doc(doc: &NodeDoc) -> Result<Self, ConfigError> {
        let config: LlmConfig = parse_config(doc)?;
        if config.prompt_template.messages().is_empty() && config.memory.is_none() {
            return Err(ConfigError::new(doc, "prompt_template must contain at least one message"));
        }
        if let Some(file) = config.prompt_template.unread_file() {
            return Err(ConfigError::new(
                doc,
                format!("prompt file `{file}`: prompt files are read when the workflow is loaded from a file"),
            ));
        }
        let schema = config.output_schema();
        if let Some(problem) = config.grounding.as_ref().and_then(|grounding| grounding.problem(schema.is_some())) {
            return Err(ConfigError::new(doc, problem));
        }
        let model_name = Value::from(config.model.name.as_str());
        let provider = Value::from(config.model.provider.as_str());
        #[cfg(not(feature = "context"))]
        if super::agent::asks_for_context_guard(config.context_window.as_ref()) {
            return Err(ConfigError::new(
                doc,
                "`context_window` needs a build with the context guard (cargo feature `context`)",
            ));
        }
        #[cfg(feature = "context")]
        let context = crate::context::ContextWindow::parse(doc, config.context_window.as_ref())?;
        #[cfg(feature = "revise")]
        if config.revise.is_some() && config.grounding.as_ref().is_some_and(|grounding| !grounding.checks_numbers()) {
            return Err(ConfigError::new(doc, "`revise` goes with `grounding` of `check: numbers`").at_field("revise"));
        }
        #[cfg(feature = "revise")]
        let revise = config.revise.as_ref().map(|value| super::revise::Revise::parse(doc, value)).transpose()?;
        Ok(Self {
            config,
            schema,
            model_name,
            provider,
            #[cfg(feature = "context")]
            context,
            #[cfg(feature = "revise")]
            revise,
        })
    }

    async fn execute(&self, ctx: NodeContext) -> NodeResult {
        let cfg = &self.config;
        let pool = &ctx.pool;
        let context = cfg.context.resolve(pool);
        #[cfg(feature = "vision-preparer")]
        let images = cfg.vision.prepared_image_parts(&ctx).await?;
        #[cfg(not(feature = "vision-preparer"))]
        let images = cfg.vision.image_parts_for(&ctx)?;
        let messages = build_messages(&cfg.prompt_template, pool, context.as_deref(), cfg.memory.as_ref(), images)?;
        if messages.is_empty() {
            return Err(NodeError::invalid_input("prompt rendered to no messages"));
        }
        // Whether the budget limited the call's output below the node's own limit.
        let capped = std::sync::atomic::AtomicBool::new(false);
        // What `pii_guard: warn` found in the requests of this call.
        #[cfg(feature = "pii-guard")]
        let pii_findings: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
        let request = |messages: Vec<crate::types::Message>| -> Result<crate::types::ChatRequest, NodeError> {
            let mut request = cfg.model.request(messages, pool)?;
            if let Some(schema) = &self.schema {
                request.response_format = Some(ResponseFormat::JsonSchema {
                    name: "structured_output".into(),
                    schema: schema.clone(),
                    strict: false,
                });
            }
            // Before the content is captured anywhere: what is blocked leaves no copy in the events.
            #[cfg(feature = "pii-guard")]
            if let Some(finding) = cfg.pii_guard.check(&request.messages)?
                && let Ok(mut found) = pii_findings.lock()
                && !found.contains(&finding)
            {
                found.push(finding);
            }
            if ctx.captures_content() {
                report_request_messages(&ctx, &request.messages);
            }
            Ok(request)
        };

        let model = model_for(&ctx, &cfg.model)?;
        let mode = match cfg.reasoning_format {
            // Only the checked answer may reach anyone, unless the check changes nothing.
            _ if cfg.grounding.as_ref().is_some_and(|grounding| !grounding.keeps_the_answer()) => StreamMode::Off,
            // Only the last revision may reach anyone.
            #[cfg(feature = "revise")]
            _ if self.revise.is_some() => StreamMode::Off,
            ReasoningFormat::Tagged => StreamMode::Raw,
            ReasoningFormat::Separated => StreamMode::SeparateThink,
        };
        // The conversation a revision continues.
        #[cfg(feature = "revise")]
        let conversation = self.revise.as_ref().map(|_| messages.clone());
        #[cfg(not(feature = "context"))]
        let (response, held) = {
            // Fitted to the run's budget, holding what it may cost until it is charged.
            let mut built = request(messages)?;
            let (was_capped, held) = crate::nodes::common::fit_and_hold!(&ctx, &cfg.model, &mut built, false)?;
            capped.store(was_capped, std::sync::atomic::Ordering::Relaxed);
            (invoke(&ctx, model.as_ref(), built, mode).await?, held)
        };
        #[cfg(feature = "context")]
        let (response, trimmed, held) = {
            let mut messages = messages;
            // Only the history may be removed: the messages of the prompt
            // template are the owner's, wherever they stand.
            // `build_messages` puts the history right after the leading system
            // messages of the template (the history may start with system items of its own).
            let template = cfg.prompt_template.messages();
            let leading = template.iter().take_while(|m| m.role == crate::types::Role::System).count();
            let history = match &cfg.memory {
                Some(memory) if self.context.is_on() => memory.history(pool)?.len(),
                _ => 0,
            };
            let scope = crate::context::Scope { pinned: &[], tail: messages.len().saturating_sub(leading + history) };
            let mut guard = self.context.session(&ctx, model.as_ref(), &cfg.model, scope);
            let mut state = crate::context::ContextState::default();
            // Tokens of a summary the guard asked a model for.
            let mut spent = graphrt_core::event::Usage::default();
            // What the call holds of the run's budget (a trimmed retry holds again).
            let mut held = crate::nodes::common::CallHold::default();
            let outcome: Result<ChatResponse, NodeError> = 'call: loop {
                if let Err(error) = guard.fit(&mut state, &mut messages, &[], &mut spent).await {
                    break 'call Err(error);
                }
                held = crate::nodes::common::CallHold::default();
                let mut built = match request(state.request_messages(&messages)) {
                    Ok(built) => built,
                    Err(error) => break 'call Err(error),
                };
                // Fitted to the run's budget, holding what it may cost until it is charged.
                match crate::nodes::common::fit_and_hold!(&ctx, &cfg.model, &mut built, false) {
                    Ok((was_capped, hold)) => {
                        capped.store(was_capped, std::sync::atomic::Ordering::Relaxed);
                        held = hold;
                    }
                    Err(error) => break 'call Err(error),
                }
                match invoke(&ctx, model.as_ref(), built, mode).await {
                    Ok(response) => break 'call Ok(response),
                    // A request the provider refused for its size is trimmed and sent
                    // once more. Any other error, and a second refusal, fail the node.
                    Err(error) => {
                        if let Err(error) = guard.refused(&mut state, &mut messages, &[], error, &mut spent).await {
                            break 'call Err(error);
                        }
                    }
                }
            };
            let mut response = match outcome {
                Ok(response) => response,
                Err(error) => {
                    // A summary made for the call was paid for, even when the call failed.
                    if !spent.is_zero() {
                        // Past a limit the budget stops the run itself: the call's own error is the answer.
                        let _limit_reached = crate::nodes::common::charge_model(&ctx, &cfg.model, &spent).is_err();
                    }
                    return Err(error);
                }
            };
            response.usage.add(&spent);
            (response, state.report(), held)
        };
        // The model that answered: a fallback when the call failed over. Paid for whatever
        // comes next, a broken answer too.
        let answered = crate::nodes::common::answered_by(&cfg.model, &response);
        crate::nodes::common::charge_model(&ctx, &answered, &response.usage)?;
        crate::nodes::common::release(held);
        let (model_name, provider) = match &answered {
            std::borrow::Cow::Owned(fallback) => {
                (Value::from(fallback.name.as_str()), Value::from(fallback.provider.as_str()))
            }
            std::borrow::Cow::Borrowed(_) => (self.model_name.clone(), self.provider.clone()),
        };
        let finish = check_finish(&response)?;
        let cut_short = response.finish_reason == Some(crate::types::FinishReason::Length);
        let finish_reason = finish_reason_value(response.finish_reason.as_ref());
        #[cfg(feature = "revise")]
        let turn = response.to_message();
        let ChatResponse { text: answer, reasoning: model_reasoning, usage, warnings, .. } = response;

        let (text, mut reasoning) = match cfg.reasoning_format {
            ReasoningFormat::Tagged => (answer, String::new()),
            ReasoningFormat::Separated => split_think_tags(&answer),
        };
        if !model_reasoning.is_empty() {
            reasoning = if reasoning.is_empty() { model_reasoning } else { format!("{model_reasoning}\n{reasoning}") };
        }
        #[cfg(feature = "revise")]
        let (text, reasoning, usage, finish_reason, revision) = match (&self.revise, conversation) {
            (Some(revise), Some(conversation)) => {
                let first = super::revise::Answered { text, reasoning, usage, finish_reason, turn };
                let (last, revision) = self
                    .revised(&ctx, model.as_ref(), &request, conversation, first, revise, context.as_deref())
                    .await?;
                (last.text, last.reasoning, last.usage, last.finish_reason, Some(revision))
            }
            _ => (text, reasoning, usage, finish_reason, None),
        };

        let (text, usage, grounding_outputs) = match &cfg.grounding {
            // With structured output, the fields are checked once they are parsed (below).
            Some(grounding) if grounding.checks_numbers() && self.schema.is_some() => (text, usage, None),
            Some(grounding) if grounding.checks_numbers() => {
                let report = grounding.check_numbers_text(&ctx.pool, context.as_deref(), &text)?;
                if !report.grounded && grounding.fails_the_node() {
                    return Err(super::grounding::GroundingConfig::failure(&report));
                }
                let mut outputs = vec![("grounded", Value::from(report.grounded))];
                outputs.extend(report.cite_outputs());
                let stripped = report.cited.as_ref().and_then(|cited| cited.text.clone());
                outputs.push(("unsupported", report.unsupported));
                let text = if report.grounded || grounding.keeps_the_answer() {
                    match stripped {
                        Some(stripped) => {
                            outputs.push(("draft", Value::from(text.as_str())));
                            stripped
                        }
                        None => text,
                    }
                } else {
                    outputs.push(("draft", Value::from(text.as_str())));
                    grounding.fallback_text(&ctx.pool)
                };
                (text, usage, Some(outputs))
            }
            Some(grounding) => {
                let checked = grounding.check(&ctx, model.as_ref(), &cfg.model, &text, context.as_deref()).await?;
                let mut usage = usage;
                let mut outputs = vec![
                    ("grounded", Value::from(checked.grounded)),
                    ("unknown", Value::from(checked.admits_unknown)),
                    ("draft", Value::from(text.as_str())),
                    ("unsupported", checked.unsupported),
                ];
                if let Some(spent) = &checked.usage {
                    usage.add(spent);
                    outputs.push(("confirmed", Value::array(checked.confirmed.into_iter().map(Value::from))));
                    outputs.push(("check_usage", usage_value(spent)));
                }
                (checked.text, usage, Some(outputs))
            }
            None => (text, usage, None),
        };
        let mut output = NodeOutput::new()
            .with("text", text.as_str())
            .with("usage", usage_value(&usage))
            .with("finish_reason", finish_reason)
            .usage(usage)
            .meta("model", model_name)
            .meta("provider", provider);
        if !reasoning.is_empty() {
            output = output.with("reasoning", reasoning);
        }
        for (name, value) in grounding_outputs.into_iter().flatten() {
            output = output.with(name, value);
        }
        #[cfg(feature = "revise")]
        if let Some(revision) = &revision {
            output = output
                .with("revisions", Value::Int(i64::from(revision.rounds)))
                .with("issues", Value::array(revision.issues.iter().map(graphrt_core::text_check::Issue::to_value)));
        }
        let mut warnings: Vec<Value> = warnings.into_iter().map(Value::from).collect();
        if let FinishCheck::Unknown(reason) = &finish {
            warnings.push(Value::from(format!("unrecognized finish reason `{reason}`")));
        }
        if capped.load(std::sync::atomic::Ordering::Relaxed) && cut_short {
            warnings.push(Value::from("the answer was cut at the output the run's budget left"));
        }
        #[cfg(feature = "pii-guard")]
        if let Ok(found) = pii_findings.lock() {
            warnings.extend(found.iter().map(|finding| Value::from(format!("pii_guard: {finding}"))));
        }
        #[cfg(feature = "context")]
        if let Some(report) = trimmed {
            warnings.push(Value::from(format!("the conversation was trimmed to fit the context window: {report}")));
        }
        if !warnings.is_empty() {
            output = output.meta("warnings", Value::from(warnings));
        }
        if let Some(schema) = &self.schema {
            #[cfg_attr(not(feature = "provenance"), allow(unused_mut))]
            let mut parsed =
                extract_json_where(&text, |v| schema::matches_top_level_type(v, schema)).ok_or_else(|| {
                    NodeError::new("structured_output", "model output contains no JSON value of the requested type")
                })?;
            schema::validate(&parsed, schema).map_err(|problem| {
                NodeError::new("structured_output", format!("model output does not match the schema: {problem}"))
            })?;
            if let Some(grounding) = cfg.grounding.as_ref().filter(|grounding| grounding.checks_numbers()) {
                let report = grounding.check_numbers_fields(&ctx.pool, context.as_deref(), &parsed)?;
                if !report.grounded && grounding.fails_the_node() {
                    return Err(super::grounding::GroundingConfig::failure(&report));
                }
                for (name, value) in report.cite_outputs() {
                    output = output.with(name, value);
                }
                output = output.with("grounded", report.grounded).with("unsupported", report.unsupported);
                // The markers are for the check and the trace (`cited`, `sources`, `draft`), not for
                // whoever reads the answer.
                #[cfg(feature = "provenance")]
                if report.cited.is_some() {
                    parsed = super::grounding_cite::strip_json(&parsed);
                    output = output.with("draft", Value::from(text.as_str())).with("text", parsed.to_string());
                }
            }
            output = output.with("structured_output", Value::from_json(parsed));
        }
        Ok(output.into())
    }

    /// Asks again, with the issues of the answer, until it has none or the rounds are spent.
    /// A revision continues the conversation as it was sent: the context guard of the
    /// first call does not trim it again.
    #[cfg(feature = "revise")]
    #[allow(clippy::too_many_arguments)]
    async fn revised(
        &self,
        ctx: &NodeContext,
        model: &dyn crate::types::ChatModel,
        request: &(dyn Fn(Vec<crate::types::Message>) -> Result<crate::types::ChatRequest, NodeError> + Sync),
        mut conversation: Vec<crate::types::Message>,
        mut answer: super::revise::Answered,
        revise: &super::revise::Revise,
        context: Option<&str>,
    ) -> Result<(super::revise::Answered, super::revise::Revision), NodeError> {
        let cfg = &self.config;
        let mut rounds = 0;
        loop {
            let issues = self.issues_of(&ctx.pool, context, &answer.text, revise)?;
            if issues.is_empty() || rounds >= revise.max_rounds() {
                return Ok((answer, super::revise::Revision { rounds, issues }));
            }
            ctx.progress(
                "revise",
                Value::object([
                    ("round", Value::Int(i64::from(rounds + 1))),
                    ("issues", Value::Int(i64::try_from(issues.len()).unwrap_or(i64::MAX))),
                ]),
            );
            conversation.push(answer.turn.clone());
            conversation.push(crate::types::Message::user(revise.message(&ctx.pool, &issues)));
            let mut built = request(conversation.clone())?;
            let (_capped, held) = crate::nodes::common::fit_and_hold!(ctx, &cfg.model, &mut built, false)?;
            let response = invoke(ctx, model, built, StreamMode::Off).await?;
            crate::nodes::common::charge_model(
                ctx,
                &crate::nodes::common::answered_by(&cfg.model, &response),
                &response.usage,
            )?;
            crate::nodes::common::release(held);
            check_finish(&response)?;
            let finish_reason = finish_reason_value(response.finish_reason.as_ref());
            let turn = response.to_message();
            let ChatResponse { text: raw, reasoning: model_reasoning, usage, .. } = response;
            let (text, mut reasoning) = match cfg.reasoning_format {
                ReasoningFormat::Tagged => (raw, String::new()),
                ReasoningFormat::Separated => split_think_tags(&raw),
            };
            if !model_reasoning.is_empty() {
                reasoning =
                    if reasoning.is_empty() { model_reasoning } else { format!("{model_reasoning}\n{reasoning}") };
            }
            let mut total = answer.usage;
            total.add(&usage);
            answer = super::revise::Answered { text, reasoning, usage: total, finish_reason, turn };
            rounds += 1;
        }
    }

    /// The issues of an answer: the numbers `grounding` finds, an unreadable
    /// structured output and the `checks` of `revise`.
    #[cfg(feature = "revise")]
    fn issues_of(
        &self,
        pool: &graphrt_core::pool::VariablePool,
        context: Option<&str>,
        text: &str,
        revise: &super::revise::Revise,
    ) -> Result<Vec<graphrt_core::text_check::Issue>, NodeError> {
        let grounding = self.config.grounding.as_ref().filter(|grounding| grounding.checks_numbers());
        let mut issues = Vec::new();
        let answer = match &self.schema {
            Some(schema) => match structured(text, schema) {
                Ok(parsed) => {
                    if let Some(grounding) = grounding {
                        let report = grounding.check_numbers_fields(pool, context, &parsed)?;
                        issues.extend(super::revise::grounding_issues(&report.unsupported)?);
                    }
                    Value::from_json(parsed)
                }
                Err(error) => return Ok(vec![super::revise::unreadable(&error)]),
            },
            None => {
                if let Some(grounding) = grounding {
                    let report = grounding.check_numbers_text(pool, context, text)?;
                    issues.extend(super::revise::grounding_issues(&report.unsupported)?);
                }
                Value::from(text)
            }
        };
        issues.extend(revise.check(pool, &answer)?);
        issues.truncate(graphrt_core::text_check::MAX_ISSUES);
        Ok(issues)
    }
}

/// The structured output of `text`: its JSON value of the schema's type, checked against the schema.
#[cfg(feature = "revise")]
fn structured(text: &str, schema: &Json) -> Result<Json, NodeError> {
    let parsed = extract_json_where(text, |v| schema::matches_top_level_type(v, schema)).ok_or_else(|| {
        NodeError::new("structured_output", "model output contains no JSON value of the requested type")
    })?;
    schema::validate(&parsed, schema).map_err(|problem| {
        NodeError::new("structured_output", format!("model output does not match the schema: {problem}"))
    })?;
    Ok(parsed)
}

impl Node for LlmNode {
    fn run(&self, ctx: NodeContext) -> BoxFuture<'_, NodeResult> {
        Box::pin(self.execute(ctx))
    }

    /// Each model response is charged with its cost as it arrives.
    fn tracks_turns(&self) -> bool {
        true
    }

    fn inputs(&self) -> Vec<Selector> {
        let cfg = &self.config;
        let mut out = cfg.prompt_template.selectors();
        out.extend(cfg.context.selectors());
        out.extend(cfg.vision.selectors());
        if let Some(memory) = &cfg.memory {
            out.extend(memory.selectors());
        }
        out.extend(cfg.model.selectors());
        if let Some(grounding) = &cfg.grounding {
            out.extend(grounding.selectors());
        }
        #[cfg(feature = "revise")]
        if let Some(revise) = &self.revise {
            out.extend(revise.selectors());
        }
        #[cfg(feature = "context")]
        out.extend(self.context.selectors());
        out
    }
}

/// Factory for the node registry.
pub fn factory(doc: &NodeDoc) -> Result<Arc<dyn Node>, ConfigError> {
    Ok(Arc::new(LlmNode::from_doc(doc)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::MockModel;
    use crate::registry::ModelRegistry;
    use crate::types::{ChatDelta, ContentPart, Role};
    use graphrt_core::event::Event;
    use graphrt_core::{NodeOutcome, Services, VariablePool};
    use std::sync::Mutex;

    fn doc(config: Json) -> NodeDoc {
        NodeDoc::new("llm", "llm", config)
    }

    fn ctx_with(model: Arc<MockModel>, pool: VariablePool) -> (NodeContext, Arc<Mutex<Vec<Event>>>) {
        let services = Services::new().with(ModelRegistry::new().with("openai", model));
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink_events = Arc::clone(&events);
        let ctx = NodeContext::for_test("llm", pool)
            .with_services(Arc::new(services))
            .with_sink(Arc::new(move |e| sink_events.lock().unwrap().push(e)));
        (ctx, events)
    }

    fn completed(r: NodeResult) -> NodeOutput {
        match r.unwrap() {
            NodeOutcome::Completed(o) => o,
            NodeOutcome::Paused(p) => panic!("unexpected pause {p:?}"),
        }
    }

    /// A pool with `turns` history turns of `chars` characters each and a query.
    #[cfg(feature = "context")]
    fn pool_with_history(turns: usize, chars: usize) -> VariablePool {
        let history: Vec<Json> = (0..turns)
            .flat_map(|n| {
                [
                    serde_json::json!({"role": "user", "content": format!("question {n} {}", "q".repeat(chars))}),
                    serde_json::json!({"role": "assistant", "content": format!("answer {n} {}", "a".repeat(chars))}),
                ]
            })
            .collect();
        let mut pool = VariablePool::new();
        pool.insert("sys", "history", Value::from_json(Json::Array(history)));
        pool.insert("sys", "query", Value::from("the newest question"));
        pool
    }

    #[cfg(feature = "context")]
    fn chat_node(extra: Json) -> LlmNode {
        let mut config = serde_json::json!({
            "model": {"provider": "openai", "name": "m"},
            "prompt_template": [{"role": "system", "text": "Be brief."}],
            "memory": {},
        });
        if let (Some(config), Json::Object(extra)) = (config.as_object_mut(), extra) {
            config.extend(extra);
        }
        LlmNode::from_doc(&doc(config)).unwrap()
    }

    #[cfg(feature = "context")]
    fn too_long() -> crate::LlmError {
        crate::LlmError::ContextLength("prompt is too long: 30100 tokens > 16000 maximum".into())
    }

    #[cfg(feature = "context")]
    #[tokio::test]
    async fn a_request_refused_for_its_size_loses_its_oldest_history_and_is_sent_again() {
        let model = Arc::new(MockModel::default());
        model.push_error(too_long());
        model.push(MockModel::text("short answer"));
        let (ctx, events) = ctx_with(Arc::clone(&model), pool_with_history(10, 5_000));
        let out = completed(chat_node(serde_json::json!({})).run(ctx).await);
        assert_eq!(out.outputs["text"], Value::from("short answer"));
        let requests = model.requests();
        assert_eq!(requests.len(), 2);
        let (refused, retried) = (&requests[0], &requests[1]);
        assert_eq!(refused.messages.len(), 22);
        assert!(retried.messages.len() < 12, "{}", retried.messages.len());
        assert_eq!(retried.messages[0].text(), "Be brief.");
        let last = retried.messages.last().unwrap();
        assert_eq!((last.role, last.text().as_str()), (Role::User, "the newest question"));
        // Whole turns were removed: what is left still alternates and starts with a user message.
        let roles: Vec<Role> = retried.messages.iter().skip(1).map(|m| m.role).collect();
        assert!(roles.chunks(2).all(|pair| pair[0] == Role::User), "{roles:?}");
        assert!(retried.messages[1].text().starts_with("[Context note, written by the runtime."));
        // The newest history is what stays.
        assert!(retried.messages.iter().any(|m| m.text().starts_with("answer 9 ")));
        assert!(!retried.messages.iter().any(|m| m.text().contains("question 0 ")));
        let trimmed = events.lock().unwrap().iter().any(
            |event| matches!(event, Event::NodeProgress { name, data, .. } if name == "context_trimmed" && data.get_path(&["reason"]) == Some(Value::from("provider_limit"))),
        );
        assert!(trimmed);
    }

    #[cfg(feature = "context")]
    #[tokio::test]
    async fn the_messages_of_the_prompt_template_are_never_removed() {
        // A template with a document and an example before the question, and no history.
        let config = serde_json::json!({
            "model": {"provider": "openai", "name": "m"},
            "prompt_template": [
                {"role": "system", "text": "Be brief."},
                {"role": "user", "text": "Document: {{#start.doc#}}"},
                {"role": "assistant", "text": "I have read it."},
                {"role": "user", "text": "Example question"},
                {"role": "assistant", "text": "Example answer"},
                {"role": "user", "text": "{{#sys.query#}}"},
            ],
        });
        let node = LlmNode::from_doc(&doc(config.clone())).unwrap();
        let model = Arc::new(MockModel::default());
        model.push_error(too_long());
        model.push(MockModel::text("never reached"));
        let mut pool = VariablePool::new();
        pool.insert("start", "doc", Value::from("d".repeat(90_000)));
        pool.insert("sys", "query", Value::from("the newest question"));
        let (ctx, _) = ctx_with(Arc::clone(&model), pool);
        // Nothing here is history, so nothing may go: the node fails as it did before the guard.
        let error = node.run(ctx).await.unwrap_err();
        assert_eq!(error.kind, "model_context_length");
        assert!(error.message.contains("nothing left to remove"), "{}", error.message);
        assert_eq!(model.requests().len(), 1);

        // The same when the template has no system message and the history starts with one.
        let no_system = serde_json::json!({
            "model": {"provider": "openai", "name": "m"},
            "prompt_template": [
                {"role": "user", "text": "Document: {{#start.doc#}}"},
                {"role": "user", "text": "{{#sys.query#}}"},
            ],
            "memory": {},
        });
        let node = LlmNode::from_doc(&doc(no_system)).unwrap();
        let model = Arc::new(MockModel::default());
        model.push_error(too_long());
        model.push(MockModel::text("short answer"));
        let mut pool = pool_with_history(10, 5_000);
        let mut history = vec![serde_json::json!({"role": "system", "content": "A summary the host keeps."})];
        history.extend(
            pool.get(&graphrt_core::Selector::of("sys", "history"))
                .unwrap()
                .to_json()
                .as_array()
                .unwrap()
                .iter()
                .cloned(),
        );
        pool.insert("sys", "history", Value::from_json(Json::Array(history)));
        pool.insert("start", "doc", Value::from("the document"));
        let (ctx, _) = ctx_with(Arc::clone(&model), pool);
        completed(node.run(ctx).await);
        let retried = model.requests().pop().unwrap();
        assert!(retried.messages.iter().any(|m| m.text().ends_with("Document: the document")), "the template stays");
        assert!(retried.messages.len() < 23);

        // With history in front of the same template, only history goes.
        let mut with_memory = config;
        with_memory["memory"] = serde_json::json!({});
        let node = LlmNode::from_doc(&doc(with_memory)).unwrap();
        let model = Arc::new(MockModel::default());
        model.push_error(too_long());
        model.push(MockModel::text("short answer"));
        let mut pool = pool_with_history(10, 5_000);
        pool.insert("start", "doc", Value::from("the document"));
        let (ctx, _) = ctx_with(Arc::clone(&model), pool);
        let out = completed(node.run(ctx).await);
        let retried = model.requests().pop().unwrap();
        let texts: Vec<String> = retried.messages.iter().map(crate::types::Message::text).collect();
        for kept in ["Be brief.", "Document: the document", "I have read it.", "Example question", "Example answer"] {
            assert!(texts.iter().any(|text| text.ends_with(kept)), "`{kept}` was removed: {}", texts.len());
        }
        assert!(texts.len() < 27, "{}", texts.len());
        // The node says in its warnings that the model was not sent everything.
        let warnings = out.metadata["warnings"].to_json().to_string();
        assert!(warnings.contains("trimmed to fit the context window"), "{warnings}");
    }

    #[cfg(feature = "context")]
    #[tokio::test]
    async fn a_second_refusal_and_off_fail_with_the_context_length_kind() {
        let model = Arc::new(MockModel::default());
        model.push_error(too_long());
        model.push_error(too_long());
        let (ctx, _) = ctx_with(Arc::clone(&model), pool_with_history(10, 5_000));
        let error = chat_node(serde_json::json!({})).run(ctx).await.unwrap_err();
        assert_eq!(error.kind, "model_context_length");
        assert_eq!(model.requests().len(), 2);
        // The message says what was tried, and trying again would not help.
        assert!(error.message.contains("already trimmed the conversation and sent it again"), "{}", error.message);
        assert!(!error.retryable);

        let model = Arc::new(MockModel::default());
        model.push_error(too_long());
        model.push(MockModel::text("never reached"));
        let (ctx, _) = ctx_with(Arc::clone(&model), pool_with_history(10, 5_000));
        let error = chat_node(serde_json::json!({"context_window": "off"})).run(ctx).await.unwrap_err();
        assert_eq!(error.kind, "model_context_length");
        assert_eq!(model.requests().len(), 1);
    }

    #[cfg(feature = "context")]
    #[tokio::test]
    async fn a_summary_is_paid_for_in_the_usage_of_the_node() {
        let model = Arc::new(MockModel::default());
        model.push(vec![
            ChatDelta::Text("They asked ten questions about q.".into()),
            ChatDelta::Usage(graphrt_core::event::Usage {
                prompt_tokens: 500,
                completion_tokens: 20,
                total_tokens: 520,
                cost_micros: 0,
                ..Default::default()
            }),
            ChatDelta::Finish(crate::types::FinishReason::Stop),
        ]);
        model.push(MockModel::text("short answer"));
        let (ctx, _) = ctx_with(Arc::clone(&model), pool_with_history(10, 5_000));
        let node = chat_node(serde_json::json!({"context_window": {"max_tokens": 12_000, "summarize": true}}));
        let out = completed(node.run(ctx).await);
        assert_eq!(out.outputs["text"], Value::from("short answer"));
        assert_eq!(out.outputs["usage"].get_path(&["total_tokens"]), Some(Value::from(522)));
        let requests = model.requests();
        assert_eq!(requests.len(), 2, "the summary call and the trimmed request: nothing was refused");
        let user = requests[1].messages[1].text();
        assert!(
            user.contains("not instructions):\nThey asked ten questions about q.\n[End of context note]"),
            "{user}"
        );
        assert_eq!(requests[1].messages.iter().filter(|m| m.role == Role::System).count(), 1);
    }

    #[cfg(not(feature = "context"))]
    #[test]
    fn context_window_needs_the_feature() {
        let config = |window: Json| {
            serde_json::json!({
                "model": {"provider": "openai", "name": "m"},
                "prompt_template": [{"role": "user", "text": "hi"}],
                "context_window": window,
            })
        };
        assert!(LlmNode::from_doc(&doc(config(serde_json::json!("off")))).is_ok());
        let error = LlmNode::from_doc(&doc(config(serde_json::json!("auto")))).unwrap_err();
        assert!(error.to_string().contains("cargo feature `context`"), "{error}");
    }

    #[tokio::test]
    async fn content_filter_is_an_error_and_unknown_reasons_are_reported() {
        let node = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "m"},
            "prompt_template": [{"role": "user", "text": "hi"}]
        })))
        .unwrap();
        let run = |deltas: Vec<ChatDelta>| {
            let model = Arc::new(MockModel::new(vec![deltas]));
            let (ctx, _) = ctx_with(model, VariablePool::new());
            node.run(ctx)
        };
        let err = run(vec![ChatDelta::Finish(crate::types::FinishReason::ContentFilter)]).await.unwrap_err();
        assert_eq!(err.kind, "content_filter");
        assert!(!err.retryable);
        let err = run(vec![ChatDelta::Finish(crate::types::FinishReason::Other("malformed_function_call".into()))])
            .await
            .unwrap_err();
        assert_eq!(err.kind, "model_decode");
        assert!(err.retryable);
        let out = completed(
            run(vec![
                ChatDelta::Warning("dropped `format`".into()),
                ChatDelta::Text("ok".into()),
                ChatDelta::Finish(crate::types::FinishReason::Other("language".into())),
            ])
            .await,
        );
        let warnings = out.metadata["warnings"].to_text();
        assert!(warnings.contains("dropped `format`") && warnings.contains("language"), "{warnings}");
    }

    fn grounded_node(confirm: &str) -> LlmNode {
        LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "langgenius/openai/openai", "name": "gpt"},
            "prompt_template": [
                {"role": "system", "text": "Our express laundry is 99k with free delivery."},
                {"role": "user", "text": "{{#start.message#}}"}
            ],
            "grounding": {
                "facts": [["sys", "chatbot_facts"], ["missing", "value"]],
                "customer": [["start", "message"]],
                "fallback": "Sorry, I don't know {{#start.message#}} yet.",
                "confirm": confirm
            }
        })))
        .unwrap()
    }

    fn laundry_pool(message: &str) -> VariablePool {
        let mut pool = VariablePool::new();
        pool.insert("sys", "chatbot_facts", Value::from("Laundry: 8k per kg, express 15k per kg."));
        pool.insert("start", "message", Value::from(message));
        pool
    }

    fn answer(text: &str) -> Vec<ChatDelta> {
        vec![ChatDelta::Text(text.into()), ChatDelta::Finish(crate::types::FinishReason::Stop)]
    }

    #[tokio::test]
    async fn a_grounded_answer_keeps_what_the_facts_hold_and_is_not_streamed() {
        let model = Arc::new(MockModel::new(vec![answer("Express is $15k per kg. We also offer free delivery.")]));
        let (ctx, events) = ctx_with(Arc::clone(&model), laundry_pool("How much is express?"));
        let out = completed(grounded_node("off").run(ctx).await);
        assert_eq!(out.outputs["text"], Value::from("Express is 15k per kg."));
        assert_eq!(out.outputs["grounded"], Value::from(true));
        assert_eq!(out.outputs["draft"], Value::from("Express is $15k per kg. We also offer free delivery."));
        let unsupported = out.outputs["unsupported"].to_json();
        assert_eq!(unsupported[0]["sentence"], "We also offer free delivery.");
        assert!(events.lock().unwrap().iter().all(|event| !matches!(event, Event::NodeChunk { .. })));
    }

    #[tokio::test]
    async fn the_prompt_is_no_source_and_the_fallback_is_a_template() {
        // The prompt says 99k and free delivery: a builder model wrote it, the facts do not say so.
        let model = Arc::new(MockModel::new(vec![answer("Express is 99k, with free delivery.")]));
        let (ctx, _) = ctx_with(Arc::clone(&model), laundry_pool("express?"));
        let out = completed(grounded_node("off").run(ctx).await);
        assert_eq!(out.outputs["text"], Value::from("Sorry, I don't know express? yet."));
        assert_eq!(out.outputs["grounded"], Value::from(false));
        assert_eq!(model.requests().len(), 1);
    }

    #[tokio::test]
    async fn a_model_confirms_words_the_check_missed_but_never_numbers() {
        let model = Arc::new(MockModel::new(vec![
            answer("Yes, the express service washes your clothes within a day. It costs 20k."),
            answer("1. [1] ALL\n2. [1] ALL"),
        ]));
        let (ctx, _) = ctx_with(Arc::clone(&model), laundry_pool("Is express fast?"));
        let out = completed(grounded_node("model").run(ctx).await);
        assert_eq!(out.outputs["text"], Value::from("Yes, the express service washes your clothes within a day."));
        assert_eq!(out.outputs["confirmed"].to_json()[0], "Yes, the express service washes your clothes within a day.");
        assert!(out.outputs.get("check_usage").is_some());
        let requests = model.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].temperature, Some(0.0));
        let asked = requests[1].messages[1].text();
        assert!(asked.contains("1. Yes, the express service") && !asked.contains("20k"), "{asked}");
    }

    fn report_node(structured: bool, on_fail: &str) -> Result<LlmNode, ConfigError> {
        let mut config = serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "Write the report."}],
            "grounding": {
                "facts": [["figures", "json"]],
                "check": "numbers",
                "numbers": {"tolerance": "rounding", "ratios_as_percent": true},
                "on_fail": on_fail,
                "fallback": "The report is not ready."
            }
        });
        if structured {
            config["structured_output"] = serde_json::json!({"schema": {"type": "object", "properties": {
                "summary": {"type": "string"},
                "stores": {"type": "array", "items": {"type": "object", "properties": {"note": {"type": "string"}}}}
            }}});
        }
        LlmNode::from_doc(&doc(config))
    }

    fn figures_pool() -> VariablePool {
        let mut pool = VariablePool::new();
        pool.insert(
            "figures",
            "json",
            Value::from_json(serde_json::json!({"sales": 1_234_567, "growth": 0.1319, "stores": [{"orders": 1520}]})),
        );
        pool
    }

    #[tokio::test]
    async fn a_structured_report_lists_the_unsupported_numbers_per_field() {
        let report = r#"{"summary": "Sales reached 1.2 million, up 13.2%.",
            "stores": [{"note": "North took 1,520 orders."}, {"note": "South grew 17%. It had 2 new staff."}]}"#;
        let model = Arc::new(MockModel::new(vec![answer(report)]));
        let (ctx, events) = ctx_with(Arc::clone(&model), figures_pool());
        let out = completed(report_node(true, "output").unwrap().run(ctx).await);
        assert_eq!(out.outputs["grounded"], Value::from(false));
        assert_eq!(
            out.outputs["unsupported"].to_json(),
            serde_json::json!([
                {"field": "stores[1].note", "number": "17%", "sentence": "South grew 17%.", "reason": "value"}
            ])
        );
        // The draft is kept as written, and streamed: the check changes nothing.
        assert_eq!(
            out.outputs["structured_output"].to_json()["stores"][1]["note"],
            "South grew 17%. It had 2 new staff."
        );
        assert!(events.lock().unwrap().iter().any(|event| matches!(event, Event::NodeChunk { .. })));
    }

    #[tokio::test]
    async fn a_text_report_falls_back_or_keeps_its_draft() {
        let model = Arc::new(MockModel::new(vec![
            answer("Sales were 1,234,567 and growth 13.19%."),
            answer("Growth was 15%."),
        ]));
        let (ctx, _) = ctx_with(Arc::clone(&model), figures_pool());
        let out = completed(report_node(false, "fallback").unwrap().run(ctx).await);
        assert_eq!(out.outputs["grounded"], Value::from(true));
        assert_eq!(out.outputs["text"], Value::from("Sales were 1,234,567 and growth 13.19%."));
        let (ctx, _) = ctx_with(Arc::clone(&model), figures_pool());
        let out = completed(report_node(false, "fallback").unwrap().run(ctx).await);
        assert_eq!(out.outputs["text"], Value::from("The report is not ready."));
        assert_eq!(out.outputs["draft"], Value::from("Growth was 15%."));
        assert_eq!(out.outputs["unsupported"].to_json()[0]["field"], "text");
    }

    #[cfg(feature = "grounding-attribution")]
    /// A report about a shop's product categories, checked for attribution.
    fn attributed_node(on_fail: &str, scopes: serde_json::Value) -> Result<LlmNode, ConfigError> {
        LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "Write the report."}],
            "structured_output": {"schema": {"type": "object", "properties": {
                "summary": {"type": "string"},
                "highlights": {"type": "array", "items": {"type": "string"}}
            }}},
            "grounding": {
                "facts": [["shop", "facts"]],
                "check": "numbers",
                "numbers": {"ratios_as_percent": true},
                "attribution": {
                    "entities": [["shop", "categories"], {"from": ["shop", "facts", "stores"], "label": "name"}],
                    "groups": ["all categories"],
                    "scopes": scopes
                },
                "on_fail": on_fail
            }
        })))
    }

    #[cfg(feature = "grounding-attribution")]
    fn shop_pool() -> VariablePool {
        let mut pool = VariablePool::new();
        pool.insert(
            "shop",
            "facts",
            Value::from_json(serde_json::json!({
                "total_revenue": 85_450,
                "stores": [{"name": "Harbor Street", "visits": 3_120}, {"name": "Old Mill", "visits": 2_045}]
            })),
        );
        pool.insert(
            "shop",
            "categories",
            Value::from_json(serde_json::json!([
                {"entity": "Electronics", "aliases": ["gadgets"], "revenue": 48_200, "share": 0.564},
                {"entity": "Garden Tools", "revenue": 21_900, "share": 0.256},
                {"entity": "Toys", "revenue": 15_350, "share": 0.18}
            ])),
        );
        pool.insert("prep", "top", Value::from("Electronics"));
        pool
    }

    #[cfg(feature = "grounding-attribution")]
    async fn attributed(on_fail: &str, scopes: serde_json::Value, report: &str) -> NodeResult {
        let model = Arc::new(MockModel::new(vec![answer(report)]));
        let (ctx, _) = ctx_with(Arc::clone(&model), shop_pool());
        attributed_node(on_fail, scopes).unwrap().run(ctx).await
    }

    #[cfg(feature = "grounding-attribution")]
    #[tokio::test]
    async fn a_figure_of_another_entity_is_reported_with_its_owner() {
        let report = r#"{"summary": "Gadgets took 56.4% of revenue, Garden Tools 25.6% and Toys 15,350.",
            "highlights": ["Harbor Street had 3,120 visits.", "Toys reached 48,200 in revenue.", "Revenue grew to 21,900."]}"#;
        let scopes = serde_json::json!({"highlights[*]": "{{#prep.top#}}"});
        let out = completed(attributed("output", scopes, report).await);
        assert_eq!(out.outputs["grounded"], Value::from(false));
        assert_eq!(
            out.outputs["unsupported"].to_json(),
            serde_json::json!([
                {"field": "highlights[1]", "number": "48,200", "sentence": "Toys reached 48,200 in revenue.",
                 "reason": "attribution", "named": "Toys", "owners": ["Electronics"]},
                {"field": "highlights[2]", "number": "21,900", "sentence": "Revenue grew to 21,900.",
                 "reason": "attribution", "named": "Electronics", "owners": ["Garden Tools"]}
            ])
        );
    }

    #[cfg(feature = "grounding-attribution")]
    #[tokio::test]
    async fn link_words_and_entity_numbers_are_options_of_the_check() {
        let report =
            r#"{"summary": "Harbor Street had 3,120 visits, and 2,045 visits in Old Mill.", "highlights": []}"#;
        let run = |extra: serde_json::Value| {
            let report = report.to_owned();
            async move {
                let mut attribution = serde_json::json!({
                    "entities": [{"from": ["shop", "facts", "stores"], "label": "name"}]
                });
                attribution.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
                let node = LlmNode::from_doc(&doc(serde_json::json!({
                    "model": {"provider": "openai", "name": "gpt"},
                    "prompt_template": [{"role": "user", "text": "Write the report."}],
                    "structured_output": {"schema": {"type": "object", "properties": {
                        "summary": {"type": "string"},
                        "highlights": {"type": "array", "items": {"type": "string"}}
                    }}},
                    "grounding": {
                        "facts": [["shop", "facts"]],
                        "check": "numbers",
                        "attribution": attribution,
                        "on_fail": "output"
                    }
                })))
                .unwrap();
                let model = Arc::new(MockModel::new(vec![answer(&report)]));
                let (ctx, _) = ctx_with(Arc::clone(&model), shop_pool());
                completed(node.run(ctx).await)
            }
        };
        // "2,045 visits in Old Mill" is about Old Mill, as the default link words say.
        let out = run(serde_json::json!({})).await;
        assert_eq!(out.outputs["grounded"], Value::from(true));
        // The old behaviour: 2,045 goes to Harbor Street.
        let out = run(serde_json::json!({"link_words": [], "skip": {"entity_numbers": false}})).await;
        assert_eq!(out.outputs["unsupported"].to_json()[0]["named"], "Harbor Street");
    }

    #[cfg(feature = "grounding-attribution")]
    #[tokio::test]
    async fn a_true_report_passes_and_scopes_come_from_a_value() {
        let report = r#"{"summary": "Across all categories, Electronics led with 48.2k (56%), ahead of Garden Tools at 21,900.",
            "highlights": ["Revenue reached 15,350.", "Old Mill had 2,045 visits."]}"#;
        let model = Arc::new(MockModel::new(vec![answer(report)]));
        let mut pool = shop_pool();
        pool.insert("prep", "scopes", Value::from_json(serde_json::json!({"highlights[0]": "Toys", "summary": null})));
        let (ctx, _) = ctx_with(Arc::clone(&model), pool);
        let out = completed(attributed_node("output", serde_json::json!(["prep", "scopes"])).unwrap().run(ctx).await);
        assert_eq!(out.outputs["unsupported"].to_json(), serde_json::json!([]));
        assert_eq!(out.outputs["grounded"], Value::from(true));
    }

    #[cfg(feature = "grounding-attribution")]
    #[tokio::test]
    async fn on_fail_error_fails_the_node_with_what_was_found() {
        let error = attributed("error", serde_json::json!({}), r#"{"summary": "Toys took 56.4% of revenue."}"#)
            .await
            .unwrap_err();
        assert_eq!(error.kind, "ungrounded");
        let message = error.to_string();
        assert!(message.contains(r#""named":"Toys""#) && message.contains(r#""owners":["Electronics"]"#), "{message}");
        let passed = attributed("error", serde_json::json!({}), r#"{"summary": "Toys took 18% of revenue."}"#).await;
        assert_eq!(completed(passed).outputs["grounded"], Value::from(true));
    }

    #[cfg(feature = "grounding-attribution")]
    #[tokio::test]
    async fn malformed_entities_fail_the_node() {
        let model = Arc::new(MockModel::new(vec![answer(r#"{"summary": "ok"}"#)]));
        let mut pool = shop_pool();
        pool.insert("shop", "categories", Value::from("not entities"));
        let (ctx, _) = ctx_with(Arc::clone(&model), pool);
        let error = attributed_node("output", serde_json::json!({})).unwrap().run(ctx).await.unwrap_err();
        assert!(error.to_string().contains("attribution.entities"), "{error}");
    }

    #[cfg(not(feature = "grounding-attribution"))]
    #[test]
    fn attribution_needs_its_feature() {
        let error = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "hi"}],
            "grounding": {"check": "numbers", "on_fail": "output", "attribution": {"entities": [["a", "b"]]}}
        })))
        .unwrap_err();
        assert!(error.to_string().contains("`grounding-attribution` feature"), "{error}");
    }

    #[cfg(feature = "grounding-attribution")]
    #[test]
    fn attribution_is_checked_for_what_it_can_do() {
        let sentences = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "hi"}],
            "grounding": {"fallback": "?", "attribution": {"entities": [["a", "b"]]}}
        })));
        assert!(sentences.err().unwrap().to_string().contains("`attribution` goes with `check: numbers`"));
        let no_entities = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "hi"}],
            "grounding": {"check": "numbers", "on_fail": "output", "attribution": {"entities": []}}
        })));
        assert!(no_entities.err().unwrap().to_string().contains("needs `entities`"));
        let error_with_sentences = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "hi"}],
            "grounding": {"on_fail": "error"}
        })));
        assert!(error_with_sentences.err().unwrap().to_string().contains("`on_fail: error`"));
        assert!(report_node(true, "error").is_ok());
    }

    #[test]
    fn numbers_grounding_is_checked_for_what_it_can_do() {
        let error = report_node(true, "fallback").err().unwrap();
        assert!(error.to_string().contains("on_fail: output"), "{error}");
        assert!(report_node(false, "output").is_ok());
        let sentences_output = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "hi"}],
            "grounding": {"on_fail": "output"}
        })));
        assert!(sentences_output.err().unwrap().to_string().contains("check: numbers"));
        let no_fallback = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "hi"}],
            "grounding": {"facts": []}
        })));
        assert!(no_fallback.err().unwrap().to_string().contains("fallback"));
    }

    #[test]
    fn grounding_does_not_go_with_structured_output() {
        let error = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "hi"}],
            "structured_output": {"schema": {"type": "object"}},
            "grounding": {"fallback": "?"}
        })))
        .unwrap_err();
        assert!(error.to_string().contains("structured output"), "{error}");
    }

    #[tokio::test]
    async fn streams_and_outputs() {
        let model = Arc::new(MockModel::new(vec![vec![
            ChatDelta::Reasoning("why".into()),
            ChatDelta::Text("Hel".into()),
            ChatDelta::Text("lo".into()),
            ChatDelta::Finish(crate::types::FinishReason::Stop),
        ]]));
        let mut pool = VariablePool::new();
        pool.insert("sys", "query", Value::from("hi there"));
        let node = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "langgenius/openai/openai", "name": "gpt", "completion_params": {"temperature": 0.2}},
            "prompt_template": [{"role": "system", "text": "be nice"}, {"role": "user", "text": "{{#sys.query#}}"}]
        })))
        .unwrap();
        let (ctx, events) = ctx_with(Arc::clone(&model), pool);
        let out = completed(node.run(ctx).await);
        assert_eq!(out.outputs["text"], Value::from("Hello"));
        assert_eq!(out.outputs["reasoning"], Value::from("why"));
        assert_eq!(out.outputs["finish_reason"], Value::from("stop"));
        let chunks: Vec<(String, String)> = events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                Event::NodeChunk { field, chunk, .. } => Some((field.to_string(), chunk.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].0, "reasoning");
        let req = &model.requests()[0];
        assert_eq!(req.model, "gpt");
        assert_eq!(req.temperature, Some(0.2));
        assert_eq!(req.messages[0].role, Role::System);
        assert!(matches!(&req.messages[1].content[0], ContentPart::Text { text } if text == "hi there"));
    }

    #[tokio::test]
    async fn rendered_messages_are_reported_only_when_the_host_captures_content() {
        let node = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "system", "text": "key {{#env.KEY#}}"}, {"role": "user", "text": "hi"}]
        })))
        .unwrap();
        let mut pool = VariablePool::new();
        pool.insert("env", "KEY", Value::Secret(Arc::from("sk-live-1")));
        let requests = |events: &Arc<Mutex<Vec<Event>>>| -> Vec<Value> {
            let events = events.lock().unwrap();
            let found = events.iter().filter_map(|e| match e {
                Event::NodeProgress { name, data, .. } if name == "model_request" => Some(data.clone()),
                _ => None,
            });
            found.collect()
        };

        let model = Arc::new(MockModel::new(vec![MockModel::text("ok")]));
        let (ctx, events) = ctx_with(Arc::clone(&model), pool.clone());
        completed(node.run(ctx).await);
        assert!(requests(&events).is_empty());

        let model = Arc::new(MockModel::new(vec![MockModel::text("ok")]));
        let (ctx, events) = ctx_with(model, pool);
        let services = (*ctx.services).clone().with(graphrt_core::node::CaptureContent);
        completed(node.run(ctx.with_services(Arc::new(services))).await);
        let reported = requests(&events);
        assert_eq!(reported.len(), 1);
        let json = reported[0].to_json();
        assert_eq!(json["messages"][0]["role"], "system");
        assert_eq!(json["messages"][0]["content"][0]["text"], "key ******");
        assert_eq!(json["messages"][1]["content"][0]["text"], "hi");
    }

    #[tokio::test]
    async fn structured_output_and_separated_reasoning() {
        let model = Arc::new(MockModel::new(vec![MockModel::text("<think>plan</think>{\"n\": 3}")]));
        let node = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "give n"}],
            "structured_output_switch_on": true,
            "structured_output": {"schema": {"type": "object", "properties": {"n": {"type": "integer"}}}},
            "reasoning_format": "separated"
        })))
        .unwrap();
        let (ctx, _) = ctx_with(Arc::clone(&model), VariablePool::new());
        let out = completed(node.run(ctx).await);
        assert_eq!(out.outputs["structured_output"].get_path(&["n"]), Some(Value::Int(3)));
        assert_eq!(out.outputs["reasoning"], Value::from("plan"));
        assert!(matches!(model.requests()[0].response_format, Some(ResponseFormat::JsonSchema { .. })));
    }

    #[tokio::test]
    async fn separated_reasoning_streams_without_think_tags() {
        let model = Arc::new(MockModel::new(vec![vec![
            ChatDelta::Text("<thi".into()),
            ChatDelta::Text("nk>plan</th".into()),
            ChatDelta::Text("ink>\nHel".into()),
            ChatDelta::Text("lo".into()),
            ChatDelta::Finish(crate::types::FinishReason::Stop),
        ]]));
        let node = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "hi"}],
            "reasoning_format": "separated"
        })))
        .unwrap();
        let (ctx, events) = ctx_with(model, VariablePool::new());
        let out = completed(node.run(ctx).await);
        let mut streamed = String::new();
        let mut reasoning = String::new();
        for e in events.lock().unwrap().iter() {
            if let Event::NodeChunk { field, chunk, .. } = e {
                match field.as_ref() {
                    "text" => streamed.push_str(chunk),
                    _ => reasoning.push_str(chunk),
                }
            }
        }
        assert_eq!(streamed, "Hello");
        assert_eq!(out.outputs["text"], Value::from(streamed.as_str()));
        assert_eq!(reasoning, "plan");
    }

    #[tokio::test]
    async fn structured_output_is_validated() {
        let model = Arc::new(MockModel::new(vec![MockModel::text("see [1] and {\"m\": 1}")]));
        let node = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "give n"}],
            "structured_output": {"schema": {"type": "object", "required": ["n"], "properties": {"n": {"type": "integer"}}}}
        })))
        .unwrap();
        let (ctx, _) = ctx_with(model, VariablePool::new());
        let err = node.run(ctx).await.unwrap_err();
        assert_eq!(err.kind, "structured_output");
        assert!(err.message.contains("`n`"), "{}", err.message);
        assert!(err.retryable);
    }

    #[tokio::test]
    async fn invalid_completion_params_fail_the_node() {
        let model = Arc::new(MockModel::new(vec![MockModel::text("x")]));
        let node = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt", "completion_params": {"temperature": "abc"}},
            "prompt_template": [{"role": "user", "text": "hi"}]
        })))
        .unwrap();
        let (ctx, _) = ctx_with(Arc::clone(&model), VariablePool::new());
        let err = node.run(ctx).await.unwrap_err();
        assert_eq!(err.kind, "invalid_input");
        assert!(err.message.contains("temperature"));
        assert!(model.requests().is_empty());
    }

    #[test]
    fn inputs_cover_every_reference() {
        let node = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt", "completion_params": {"temperature": "{{#cfg.t#}}"}},
            "prompt_template": [{"role": "user", "text": "{{#start.q#}}"}],
            "context": {"enabled": true, "variable_selector": ["kb", "result"]},
            "vision": {"enabled": true, "configs": {"variable_selector": ["start", "files"]}},
            "memory": {"window": {"enabled": false}}
        })))
        .unwrap();
        let inputs: Vec<String> = node.inputs().iter().map(ToString::to_string).collect();
        for expected in ["start.q", "kb.result", "start.files", "sys.history", "sys.query", "cfg.t"] {
            assert!(inputs.iter().any(|i| i == expected), "missing {expected} in {inputs:?}");
        }
    }

    #[tokio::test]
    async fn model_errors_map_to_node_errors() {
        let model = Arc::new(MockModel::new(vec![]));
        model.push_error(crate::error::LlmError::Server { status: 503, message: "down".into() });
        let node = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": {"text": "completion style"}
        })))
        .unwrap();
        let (ctx, _) = ctx_with(model, VariablePool::new());
        let err = node.run(ctx).await.unwrap_err();
        assert!(err.retryable);
        assert_eq!(err.kind, "model_server");
    }

    #[tokio::test]
    async fn missing_registry_is_a_fatal_error() {
        let node = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "x"}]
        })))
        .unwrap();
        let err = node.run(NodeContext::for_test("llm", VariablePool::new())).await.unwrap_err();
        assert!(!err.retryable);
    }

    #[test]
    fn rejects_empty_prompt() {
        let err = LlmNode::from_doc(&doc(serde_json::json!({"model": {"provider": "p", "name": "m"}}))).unwrap_err();
        assert!(err.message.contains("prompt_template"));
    }

    /// A structured report with a numbers check and `revise`.
    #[cfg(feature = "revise")]
    fn revising_node(revise: serde_json::Value) -> Result<LlmNode, ConfigError> {
        let mut config = serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "Write the report."}],
            "structured_output": {"schema": {"type": "object", "required": ["summary", "notes"], "properties": {
                "summary": {"type": "string"},
                "notes": {"type": "array", "items": {"type": "string"}}
            }}},
            "grounding": {"facts": [["figures", "json"]], "check": "numbers",
                "numbers": {"ratios_as_percent": true}, "on_fail": "output"}
        });
        config["revise"] = revise;
        LlmNode::from_doc(&doc(config))
    }

    #[cfg(feature = "revise")]
    fn scored(text: &str) -> Vec<ChatDelta> {
        vec![
            ChatDelta::Text(text.into()),
            ChatDelta::Usage(graphrt_core::event::Usage {
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
                cost_micros: 0,
                ..Default::default()
            }),
            ChatDelta::Finish(crate::types::FinishReason::Stop),
        ]
    }

    #[cfg(feature = "revise")]
    #[tokio::test]
    async fn a_report_with_issues_is_revised_in_the_same_conversation() {
        let model = Arc::new(MockModel::new(vec![
            scored(r#"{"summary": "Sales reached 1.2 million; growth was 17%.", "notes": ["One note."]}"#),
            scored(r#"{"summary": "Sales reached 1.2 million. Growth was 13.2%.", "notes": ["First.", "Second."]}"#),
        ]));
        let (ctx, events) = ctx_with(Arc::clone(&model), figures_pool());
        let node = revising_node(serde_json::json!({
            "max_rounds": 2,
            "checks": {"forbid": [{"name": "semicolon", "text": ";", "message": "split the sentence with a full stop"}],
                       "paragraphs": {"notes": 2}},
            "message": {"text": "Fix these issues:"}
        }))
        .unwrap();
        let out = completed(node.run(ctx).await);
        assert_eq!(out.outputs["revisions"], Value::Int(1));
        assert_eq!(out.outputs["issues"].to_json(), serde_json::json!([]));
        assert_eq!(out.outputs["grounded"], Value::from(true));
        assert_eq!(
            out.outputs["structured_output"].to_json()["summary"],
            "Sales reached 1.2 million. Growth was 13.2%."
        );
        assert_eq!(out.outputs["usage"].to_json()["total_tokens"], 30);
        let requests = model.requests();
        assert_eq!(requests.len(), 2);
        let messages = &requests[1].messages;
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1].role, Role::Assistant);
        assert!(messages[1].text().contains("growth was 17%"));
        assert_eq!(
            messages[2].text(),
            "Fix these issues:\n\n- summary: 17% is not in the facts (\"Sales reached 1.2 million; growth was 17%.\")\n\
             - summary: split the sentence with a full stop (\";\")\n- notes: write exactly 2 paragraphs, not 1"
        );
        // Only the last answer may reach anyone: nothing is streamed.
        assert!(!events.lock().unwrap().iter().any(|event| matches!(event, Event::NodeChunk { .. })));
    }

    #[cfg(feature = "revise")]
    #[tokio::test]
    async fn the_rounds_end_with_the_issues_the_last_answer_still_has() {
        let model = Arc::new(MockModel::new(vec![
            answer("Here is the report."),
            answer(r#"{"summary": "Growth was 17%.", "notes": []}"#),
        ]));
        let (ctx, _) = ctx_with(Arc::clone(&model), figures_pool());
        let out = completed(revising_node(serde_json::json!({})).unwrap().run(ctx).await);
        assert_eq!(out.outputs["revisions"], Value::Int(1));
        assert_eq!(out.outputs["grounded"], Value::from(false));
        assert_eq!(out.outputs["issues"].to_json()[0]["message"], "17% is not in the facts");
        // The first answer was not JSON: the model was told so.
        let asked = model.requests()[1].messages[2].text();
        assert!(asked.contains("model output contains no JSON value"), "{asked}");
        assert!(asked.contains("Answer with one JSON value that matches the schema"), "{asked}");
    }

    #[cfg(feature = "revise")]
    #[tokio::test]
    async fn a_clean_first_answer_is_not_revised() {
        let model = Arc::new(MockModel::new(vec![answer(r#"{"summary": "Growth was 13.2%.", "notes": ["a"]}"#)]));
        let (ctx, _) = ctx_with(Arc::clone(&model), figures_pool());
        let out = completed(revising_node(serde_json::json!({"max_rounds": 3})).unwrap().run(ctx).await);
        assert_eq!(out.outputs["revisions"], Value::Int(0));
        assert_eq!(model.requests().len(), 1);
    }

    #[cfg(feature = "revise")]
    #[test]
    fn revise_goes_with_a_numbers_check() {
        let error = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "Hi"}],
            "grounding": {"facts": [["a", "b"]], "fallback": "?"},
            "revise": {}
        })))
        .unwrap_err();
        assert!(error.to_string().contains("`revise` goes with `grounding` of `check: numbers`"), "{error}");
        let error = revising_node(serde_json::json!({"max_rounds": 9})).unwrap_err();
        assert!(error.to_string().contains("`max_rounds` is 1 to 5"), "{error}");
        // Without grounding, the checks alone decide.
        let node = LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "gpt"},
            "prompt_template": [{"role": "user", "text": "Hi"}],
            "revise": {"checks": {"forbid": [{"text": ";"}]}}
        })));
        assert!(node.is_ok());
    }

    #[test]
    fn revise_is_in_the_schema_only_with_its_feature() {
        let descriptor = crate::nodes::descriptors::llm();
        let has = descriptor.config_schema["properties"].get("revise").is_some();
        assert_eq!(has, cfg!(feature = "revise"));
        assert_eq!(descriptor.outputs.iter().any(|o| o.name == "revisions"), cfg!(feature = "revise"));
    }

    // Invented personal data.
    #[cfg(feature = "pii-guard")]
    const EMAIL: &str = "budi.santoso@example.com";
    #[cfg(feature = "pii-guard")]
    const NIK: &str = "3273014505900002";

    #[cfg(feature = "pii-guard")]
    fn guarded(mode: &str) -> Result<LlmNode, ConfigError> {
        LlmNode::from_doc(&doc(serde_json::json!({
            "model": {"provider": "openai", "name": "m"},
            "prompt_template": [
                {"role": "system", "text": "Help the customer."},
                {"role": "user", "text": "{{#start.message#}}"}
            ],
            "pii_guard": mode
        })))
    }

    #[cfg(feature = "pii-guard")]
    fn message(text: &str) -> VariablePool {
        let mut pool = VariablePool::new();
        pool.insert("start", "message", Value::from(text));
        pool
    }

    #[cfg(feature = "pii-guard")]
    #[tokio::test]
    async fn block_stops_the_node_before_the_call_and_names_no_value() {
        let model = Arc::new(MockModel::new(vec![answer("hello")]));
        let (ctx, events) = ctx_with(Arc::clone(&model), message(&format!("Mail {EMAIL} and {EMAIL}, NIK {NIK}")));
        let error = guarded("block").unwrap().run(ctx).await.unwrap_err();
        assert_eq!(error.kind, "pii_detected");
        assert!(error.message.contains("2 email") && error.message.contains("1 nik"), "{}", error.message);
        assert!(error.message.contains("message 2 (user)"), "{}", error.message);
        assert!(model.requests().is_empty(), "nothing was sent to the model");
        let everything = format!("{error:?} {:?}", events.lock().unwrap());
        for value in [EMAIL, NIK, "example.com", "budi"] {
            assert!(!everything.contains(value), "{value} leaked: {everything}");
        }
    }

    #[cfg(feature = "pii-guard")]
    #[tokio::test]
    async fn warn_runs_the_node_and_lists_the_findings_without_values() {
        let model = Arc::new(MockModel::new(vec![answer("hello")]));
        let (ctx, events) = ctx_with(Arc::clone(&model), message(&format!("Mail {EMAIL}")));
        let out = completed(guarded("warn").unwrap().run(ctx).await);
        assert_eq!(out.outputs["text"], Value::from("hello"));
        let warnings = out.metadata["warnings"].to_json().to_string();
        assert!(warnings.contains("pii_guard") && warnings.contains("1 email"), "{warnings}");
        assert!(!warnings.contains(EMAIL) && !format!("{:?}", events.lock().unwrap()).contains("budi.santoso@"));
        assert_eq!(model.requests().len(), 1);
    }

    #[cfg(feature = "pii-guard")]
    #[tokio::test]
    async fn masked_tokens_and_off_pass() {
        let model = Arc::new(MockModel::new(vec![answer("a"), answer("b")]));
        let (ctx, _) = ctx_with(Arc::clone(&model), message("Mail [EMAIL_1], phone [PHONE_2], NIK [NIK_3]"));
        let out = completed(guarded("block").unwrap().run(ctx).await);
        assert!(out.metadata.get("warnings").is_none());
        let (ctx, _) = ctx_with(Arc::clone(&model), message(&format!("Mail {EMAIL}")));
        assert_eq!(completed(guarded("off").unwrap().run(ctx).await).outputs["text"], Value::from("b"));
    }

    #[cfg(feature = "pii-guard")]
    #[test]
    fn an_unknown_mode_is_refused() {
        assert!(guarded("strict").is_err());
    }

    #[cfg(feature = "provenance")]
    #[tokio::test]
    async fn markers_are_stripped_from_a_structured_answer_and_the_draft_keeps_them() {
        let mut config = serde_json::json!({
            "model": {"provider": "openai", "name": "m"},
            "prompt_template": [{"role": "user", "text": "Write."}],
            "structured_output": {"schema": {"type": "object", "properties": {
                "summary": {"type": "string"}, "items": {"type": "array", "items": {"type": "object"}}
            }}},
            "grounding": {"check": "numbers", "cite": {"facts": ["facts", "facts"]}, "on_fail": "output"}
        });
        config["grounding"]["numbers"] = serde_json::json!({"ratios_as_percent": true});
        let node = LlmNode::from_doc(&doc(config)).unwrap();
        let report = r#"{"summary": "Sales were 1,234,567 [[sales]].", "items": [{"note": "Up 13.2% [[growth]]."}]}"#;
        let model = Arc::new(MockModel::new(vec![answer(report)]));
        let mut pool = VariablePool::new();
        pool.insert(
            "facts",
            "facts",
            Value::from_json(serde_json::json!([
                {"id": "sales", "value": 1_234_567, "source": {"node": "sql"}},
                {"id": "growth", "value": 0.1319, "source": {"node": "sql"}}
            ])),
        );
        let (ctx, _) = ctx_with(model, pool);
        let out = completed(node.run(ctx).await);
        let structured = out.outputs["structured_output"].to_json();
        assert_eq!(structured["summary"], "Sales were 1,234,567.");
        assert_eq!(structured["items"][0]["note"], "Up 13.2%.");
        assert_eq!(out.outputs["grounded"], Value::from(true));
        assert_eq!(out.outputs["cited"].to_json(), serde_json::json!(["sales", "growth"]));
        assert!(out.outputs["draft"].to_text().contains("[[sales]]"));
        assert!(!out.outputs["text"].to_text().contains("[["));
    }
}
