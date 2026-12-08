//! Tool calls (agents and `tool` nodes, over plugins, MCP servers and native
//! tools), recorded and replayed.

use std::sync::Arc;
use std::time::Instant;

use futures::future::BoxFuture;
use graphrt_core::Value;
use graphrt_core::tool::{ToolCallContext, ToolError, ToolImage, ToolOutput, ToolRegistry, ToolRuntime, ToolSpec};
use serde_json::{Value as Json, json};

use crate::format::{Kind, millis};
use crate::scope;
use crate::session::{Lookup, Mode, Session};

/// Wrap every provider of `registry`, and stand in for the providers the
/// recording has calls of but the run does not have (a replay on a machine
/// without the MCP server or the plugin).
pub fn instrument_tools(registry: &ToolRegistry, session: &Arc<Session>) -> ToolRegistry {
    let mut wrapped = ToolRegistry::new();
    for (name, runtime) in registry.providers() {
        let tools = RecordingTools {
            provider: name.to_owned(),
            inner: Some(Arc::clone(runtime)),
            session: Arc::clone(session),
        };
        wrapped.add(name, Arc::new(tools));
    }
    let mut providers: Vec<String> = session.targets(Kind::Tools);
    providers.extend(
        session
            .targets(Kind::Tool)
            .iter()
            .filter_map(|target| target.split_once('/').map(|(provider, _)| provider.to_owned())),
    );
    for provider in providers {
        if wrapped.get(&provider).is_none() {
            let tools = RecordingTools { provider: provider.clone(), inner: None, session: Arc::clone(session) };
            wrapped.add(provider, Arc::new(tools));
        }
    }
    wrapped
}

#[derive(Debug)]
struct RecordingTools {
    provider: String,
    /// `None` for a provider the recording has and this run does not.
    inner: Option<Arc<dyn ToolRuntime>>,
    session: Arc<Session>,
}

impl RecordingTools {
    fn unavailable(&self, what: &str) -> ToolError {
        ToolError {
            tool: self.provider.clone(),
            message: format!(
                "replay: tool provider `{}` is not configured in this run, and the recording has no {what} for it to serve",
                self.provider
            ),
        }
    }
}

impl ToolRuntime for RecordingTools {
    fn list(&self) -> BoxFuture<'_, Result<Vec<ToolSpec>, ToolError>> {
        Box::pin(async move {
            let mode = self.session.mode();
            if mode.serves()
                && let Some(entry) = self.session.first(Kind::Tools, &self.provider)
            {
                return decode_specs(entry.output.as_ref())
                    .map_err(|message| ToolError { tool: self.provider.clone(), message });
            }
            if !mode.goes_live() {
                let message = self.session.miss(format!(
                    "replay: the recording `{}` has no tool list for provider `{}`; record it again with `--record`.",
                    self.session.path().display(),
                    self.provider
                ));
                return Err(ToolError { tool: self.provider.clone(), message });
            }
            let inner = self.inner.as_ref().ok_or_else(|| self.unavailable("tool list"))?;
            let specs = inner.list().await?;
            if mode == Mode::Auto || self.session.first(Kind::Tools, &self.provider).is_none() {
                let output = json!({"tools": serde_json::to_value(&specs).unwrap_or(Json::Null)});
                self.session
                    .record(Kind::Tools, &self.provider, None, &json!({}), Ok(&output))
                    .map_err(|e| ToolError { tool: self.provider.clone(), message: e.to_string() })?;
            }
            Ok(specs)
        })
    }

    fn call<'a>(
        &'a self,
        name: &'a str,
        arguments: Json,
        context: &'a ToolCallContext,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let target = format!("{}/{name}", self.provider);
            let node = scope::current();
            let node = node.as_deref();
            let input = json!({"arguments": arguments});
            let mode = self.session.mode();
            if mode.serves() {
                match self.session.lookup(Kind::Tool, &target, node, &input) {
                    Lookup::Hit(entry) => {
                        return decode_output(entry.output.as_ref())
                            .map_err(|message| ToolError { tool: target.clone(), message });
                    }
                    Lookup::Miss(message) if mode == Mode::Replay => {
                        return Err(ToolError { tool: target, message: self.session.miss(message) });
                    }
                    Lookup::Miss(_) => {}
                }
            }
            let inner = self.inner.as_ref().ok_or_else(|| self.unavailable("call"))?;
            let started = Instant::now();
            let output = inner.call(name, arguments, context).await?;
            self.session
                .record_timed(Kind::Tool, &target, node, &input, Ok(&encode_output(&output)), millis(started))
                .map_err(|e| ToolError { tool: target.clone(), message: e.to_string() })?;
            Ok(output)
        })
    }

    fn accepts_secrets(&self) -> bool {
        // Secrets are never recorded. Without a real provider they go nowhere, so a
        // workflow that passes a `tool_context` replays as it ran.
        self.inner.as_ref().is_none_or(|inner| inner.accepts_secrets())
    }
}

fn decode_specs(output: Option<&Json>) -> Result<Vec<ToolSpec>, String> {
    let tools = output.and_then(|o| o.get("tools")).cloned().unwrap_or(Json::Null);
    serde_json::from_value(tools).map_err(|e| format!("replay: a recorded tool list is malformed: {e}"))
}

fn encode_output(output: &ToolOutput) -> Json {
    let mut out = serde_json::Map::new();
    out.insert("text".into(), json!(output.text));
    if !matches!(output.data, Value::Null) {
        out.insert("data".into(), output.data.to_json());
    }
    out.insert("is_error".into(), json!(output.is_error));
    if !output.images.is_empty() {
        out.insert("images".into(), serde_json::to_value(&output.images).unwrap_or(Json::Null));
    }
    if output.cost_micros != 0 {
        out.insert("cost_micros".into(), json!(output.cost_micros));
    }
    #[cfg(feature = "tool-error-types")]
    if let Some(kind) = &output.error_type {
        out.insert("error_type".into(), json!(kind));
    }
    Json::Object(out)
}

fn decode_output(output: Option<&Json>) -> Result<ToolOutput, String> {
    let output = output.ok_or("replay: a recorded tool call has no output")?;
    let images: Vec<ToolImage> = match output.get("images") {
        Some(images) => serde_json::from_value(images.clone())
            .map_err(|e| format!("replay: recorded tool images are malformed: {e}"))?,
        None => Vec::new(),
    };
    #[allow(unused_mut)]
    let mut result = ToolOutput {
        text: output.get("text").and_then(Json::as_str).unwrap_or_default().to_owned(),
        data: output.get("data").cloned().map_or(Value::Null, Value::from_json),
        is_error: output.get("is_error").and_then(Json::as_bool).unwrap_or(false),
        images,
        cost_micros: output.get("cost_micros").and_then(Json::as_u64).unwrap_or(0),
        ..ToolOutput::default()
    };
    #[cfg(feature = "tool-error-types")]
    {
        result.error_type = output.get("error_type").and_then(Json::as_str).map(str::to_owned);
    }
    Ok(result)
}
