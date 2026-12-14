//! Anthropic Messages API provider (streaming, tool use, extended thinking).
//!
//! Extended thinking is enabled through [`ChatRequest::extra`], e.g.
//! `{"thinking": {"type": "adaptive"}}`. Signed thinking
//! blocks are returned as provider state and replayed on the next turn, which
//! the API requires when thinking is combined with tool use.
//!
//! A JSON Schema response format is sent as native structured output
//! (`output_config.format`) to the models that take it, adapted by
//! [`crate::anthropic_schema`]; other models, and schemas the API would refuse,
//! get the schema in the system prompt instead. [`ChatRequest::effort`] is sent
//! as `output_config.effort`.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use graphrt_core::event::Usage;
use serde_json::{Map, Value as Json, json};

use crate::credentials::{Credential, CredentialSource};
use crate::error::LlmError;
use crate::http::{Decoded, SseDecoder, send_sse};
use crate::sse::SseEvent;
use crate::types::{
    ChatDelta, ChatModel, ChatRequest, ChatStream, ContentPart, FinishReason, Message, ResponseFormat, Role,
    ToolChoice, check_extra,
};

/// API version header value.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";
/// `max_tokens` used when the request does not set one (the API requires it).
pub const DEFAULT_MAX_TOKENS: u32 = 4096;

/// Configuration of the Anthropic endpoint.
#[derive(Clone)]
pub struct AnthropicConfig {
    /// Base URL without `/v1/messages`.
    pub base_url: String,
    pub api_key: Option<String>,
    /// Extra headers (e.g. `anthropic-beta`).
    pub headers: Vec<(String, String)>,
    pub connect_timeout: Duration,
    /// Per-request credential source. When set it replaces `api_key`; its headers are
    /// appended and its `base_url`, if any, overrides `base_url`. A 401/403 response
    /// invalidates the credential and the request is retried once.
    pub credentials: Option<Arc<dyn CredentialSource>>,
    /// Provider name passed to the credential source (default `anthropic`).
    pub credential_name: String,
    /// Mark a long system prompt for the provider's prompt cache (`cache_control`), so the same instructions
    /// sent on every call of a conversation are read from the cache (default on). The provider caches only
    /// above its own minimum length and ignores the mark below it; usage then reports `cache_read_tokens`.
    pub cache_system: bool,
}

impl fmt::Debug for AnthropicConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnthropicConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("headers", &self.headers.iter().map(|(k, _)| k).collect::<Vec<_>>())
            .field("credentials", &self.credentials.as_ref().map(|_| "<source>"))
            .field("credential_name", &self.credential_name)
            .finish_non_exhaustive()
    }
}

impl Default for AnthropicConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.anthropic.com".to_owned(),
            api_key: None,
            headers: Vec::new(),
            connect_timeout: Duration::from_secs(10),
            credentials: None,
            credential_name: "anthropic".to_owned(),
            cache_system: true,
        }
    }
}

impl AnthropicConfig {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self { api_key: Some(api_key.into()), ..Self::default() }
    }

    /// Ask `source` for a credential before every request (see [`crate::credentials`]).
    pub fn with_credentials(mut self, source: Arc<dyn CredentialSource>) -> Self {
        self.credentials = Some(source);
        self
    }

    /// Provider name passed to the credential source.
    pub fn credential_name(mut self, name: impl Into<String>) -> Self {
        self.credential_name = name.into();
        self
    }
}

/// Anthropic chat model endpoint.
#[derive(Clone)]
pub struct AnthropicModel {
    config: AnthropicConfig,
    client: crate::http::LazyClient,
}

impl fmt::Debug for AnthropicModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnthropicModel").field("config", &self.config).finish_non_exhaustive()
    }
}

impl AnthropicModel {
    pub fn new(config: AnthropicConfig) -> Result<Self, LlmError> {
        let client = crate::http::LazyClient::new(config.connect_timeout);
        Ok(Self { config, client })
    }
}

impl AnthropicModel {
    fn request(&self, body: &Json, credential: Option<&Credential>) -> Result<reqwest::RequestBuilder, LlmError> {
        let endpoint =
            crate::http::resolve_endpoint(&self.config.base_url, credential.and_then(|c| c.base_url.as_deref()))?;
        let url = format!("{}/v1/messages", endpoint.base_url.trim_end_matches('/'));
        let mut builder = self.client.get()?.post(url).json(body).header("anthropic-version", ANTHROPIC_VERSION);
        let key = credential.map(|c| c.secret.as_str()).or(self.config.api_key.as_deref());
        if let Some(key) = key {
            builder = builder.header("x-api-key", key);
        }
        if endpoint.send_static {
            for (k, v) in &self.config.headers {
                builder = builder.header(k.as_str(), v.as_str());
            }
        }
        if let Some(credential) = credential {
            for (k, v) in &credential.headers {
                builder = builder.header(k.as_str(), v.as_str());
            }
        }
        Ok(builder)
    }
}

impl ChatModel for AnthropicModel {
    fn param_dialect(&self) -> Option<crate::params::ParamDialect> {
        Some(crate::params::ParamDialect::Anthropic)
    }

    fn default_max_tokens(&self) -> Option<u32> {
        Some(DEFAULT_MAX_TOKENS)
    }

    fn chat(&self, mut request: ChatRequest) -> BoxFuture<'_, Result<ChatStream, LlmError>> {
        Box::pin(async move {
            let sampling = crate::params::fit_claude_sampling(&mut request);
            let (body, format) = build_body_with(&request, self.config.cache_system)?;
            let warning = match (sampling, format) {
                (Some(a), Some(b)) => Some(format!("{a}; {b}")),
                (a, b) => a.or(b),
            };
            let name = self.config.credential_name.as_str();
            let mut retried = false;
            loop {
                let credential = match &self.config.credentials {
                    Some(source) => Some(source.credential(name).await?),
                    None => None,
                };
                let result = send_sse(self.request(&body, credential.as_ref())?, AnthropicDecoder::default()).await;
                match (result, &self.config.credentials) {
                    // The credential was rejected: drop it and retry once with a fresh one.
                    (Err(LlmError::Auth(_)), Some(source)) if !retried => {
                        source.invalidate(name);
                        retried = true;
                    }
                    (result, _) => return result.map(|stream| crate::params::with_warning(stream, warning)),
                }
            }
        })
    }
}

/// Convert an image URL into an Anthropic image source (`url` or inline `base64`).
fn image_source(url: &str) -> Json {
    if let Some(rest) = url.strip_prefix("data:")
        && let Some((meta, data)) = rest.split_once(',')
        && let Some(media_type) = meta.strip_suffix(";base64")
    {
        return json!({"type": "base64", "media_type": media_type, "data": data});
    }
    json!({"type": "url", "url": url})
}

fn content_blocks(parts: &[ContentPart]) -> Vec<Json> {
    parts
        .iter()
        .filter_map(|p| match p {
            ContentPart::Text { text } if text.is_empty() => None,
            ContentPart::Text { text } => Some(json!({"type": "text", "text": text})),
            ContentPart::Image { url, .. } => Some(json!({"type": "image", "source": image_source(url)})),
        })
        .collect()
}

/// `tool_result.content`: the text, or text and image blocks when the tool
/// returned images (Anthropic accepts images inside tool results).
fn tool_result_content(m: &Message) -> Json {
    if m.images().next().is_none() {
        return Json::String(m.text());
    }
    Json::Array(content_blocks(&m.content))
}

/// Build the JSON request body.
/// A system prompt shorter than this many characters is not marked for the cache: the provider would not keep it.
pub const MIN_CACHED_SYSTEM_CHARS: usize = 4_000;

#[cfg(test)]
pub(crate) fn build_body(req: &ChatRequest) -> Result<Json, LlmError> {
    build_body_with(req, false).map(|(body, _)| body)
}

/// Effort levels of `output_config.effort`.
pub const EFFORT_LEVELS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// [`build_body`], marking a long system prompt for the provider's prompt cache when `cache_system` is set.
/// Also returns a warning when a JSON Schema the model could take natively had to go in the system prompt.
pub(crate) fn build_body_with(req: &ChatRequest, cache_system: bool) -> Result<(Json, Option<String>), LlmError> {
    check_extra(req)?;
    let mut system_parts: Vec<String> = Vec::new();
    // (role, blocks); consecutive messages with the same role are merged, as the API requires alternation.
    let mut turns: Vec<(&'static str, Vec<Json>)> = Vec::new();
    let mut push = |role: &'static str, blocks: Vec<Json>| {
        if blocks.is_empty() {
            return;
        }
        match turns.last_mut() {
            Some((last_role, last_blocks)) if *last_role == role => last_blocks.extend(blocks),
            _ => turns.push((role, blocks)),
        }
    };
    for m in &req.messages {
        match m.role {
            Role::System => system_parts.push(m.text()),
            Role::User => push("user", content_blocks(&m.content)),
            Role::Tool => {
                let id = m
                    .tool_call_id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| LlmError::Config("tool message without tool_call_id".into()))?;
                push(
                    "user",
                    vec![json!({"type": "tool_result", "tool_use_id": id, "content": tool_result_content(m)})],
                );
            }
            Role::Assistant => {
                let mut blocks = Vec::new();
                if let Some(Json::Array(state)) = &m.provider_state {
                    blocks.extend(state.iter().cloned());
                }
                blocks.extend(content_blocks(&m.content));
                for c in &m.tool_calls {
                    // The API needs the input as an object; a malformed call must not be replayed as `{}`.
                    let input = c.arguments_json().map_err(|e| LlmError::Config(e.to_string()))?;
                    blocks.push(json!({"type": "tool_use", "id": c.id, "name": c.name, "input": input}));
                }
                push("assistant", blocks);
            }
        }
    }

    let mut output_config = Map::new();
    if let Some(effort) = &req.effort {
        if !EFFORT_LEVELS.contains(&effort.as_str()) {
            return Err(LlmError::Config(format!(
                "`effort` must be one of low, medium, high, xhigh, max (got `{effort}`)"
            )));
        }
        output_config.insert("effort".into(), json!(effort));
    }
    let mut warning = None;
    match &req.response_format {
        Some(ResponseFormat::JsonObject) => {
            system_parts.push("Respond with a single valid JSON object and nothing else.".to_owned());
        }
        // An `output_config.format` of the extra parameters is sent as is.
        Some(ResponseFormat::JsonSchema { .. }) if extra_output_format(req) => {}
        Some(ResponseFormat::JsonSchema { schema, .. }) => match native_format(&req.model, schema) {
            Ok(format) => {
                output_config.insert("format".into(), format);
            }
            Err(problem) => {
                warning = problem;
                system_parts.push(format!(
                    "Respond with a single valid JSON value matching this JSON Schema and nothing else:\n{schema}"
                ));
            }
        },
        None | Some(ResponseFormat::Text) => {}
    }

    let mut body = Map::new();
    body.insert("model".into(), json!(req.model));
    // The budget's limit lowers the default too: the API requires a value.
    let max_tokens = req.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS).min(req.budget_max_tokens.unwrap_or(u32::MAX));
    body.insert("max_tokens".into(), json!(max_tokens));
    body.insert("stream".into(), json!(true));
    let system: Vec<&String> = system_parts.iter().filter(|s| !s.is_empty()).collect();
    if !system.is_empty() {
        let joined: Vec<&str> = system.iter().map(|s| s.as_str()).collect();
        let text = joined.join("\n\n");
        if cache_system && text.chars().count() >= MIN_CACHED_SYSTEM_CHARS {
            body.insert(
                "system".into(),
                json!([{ "type": "text", "text": text, "cache_control": { "type": "ephemeral" } }]),
            );
        } else {
            body.insert("system".into(), json!(text));
        }
    }
    let messages: Vec<Json> =
        turns.into_iter().map(|(role, blocks)| json!({"role": role, "content": blocks})).collect();
    body.insert("messages".into(), Json::Array(messages));
    if !req.tools.is_empty() {
        let tools: Vec<Json> = req
            .tools
            .iter()
            .map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.parameters}))
            .collect();
        body.insert("tools".into(), Json::Array(tools));
    }
    if let Some(choice) = &req.tool_choice {
        let v = match choice {
            ToolChoice::Auto => json!({"type": "auto"}),
            ToolChoice::None => json!({"type": "none"}),
            ToolChoice::Required => json!({"type": "any"}),
            ToolChoice::Tool(name) => json!({"type": "tool", "name": name}),
        };
        body.insert("tool_choice".into(), v);
    }
    if let Some(t) = req.temperature {
        body.insert("temperature".into(), json!(t));
    }
    if let Some(p) = req.top_p {
        body.insert("top_p".into(), json!(p));
    }
    if !req.stop.is_empty() {
        body.insert("stop_sequences".into(), json!(req.stop));
    }
    for (k, v) in &req.extra {
        match (k.as_str(), v) {
            // The extra `output_config` adds to the request's own (`effort`, `format`), which win.
            ("output_config", Json::Object(extra)) => {
                for (key, value) in extra {
                    output_config.entry(key.clone()).or_insert_with(|| value.clone());
                }
            }
            _ => {
                body.insert(k.clone(), v.clone());
            }
        }
    }
    if !output_config.is_empty() {
        body.insert("output_config".into(), Json::Object(output_config));
    }
    Ok((Json::Object(body), warning))
}

/// Whether the extra parameters already set `output_config.format`.
fn extra_output_format(req: &ChatRequest) -> bool {
    req.extra.get("output_config").and_then(|c| c.get("format")).is_some()
}

/// The `output_config.format` for `schema`, or, when it must go in the system prompt instead,
/// the warning to give (none for a model that does not take the native format).
fn native_format(model: &str, schema: &Json) -> Result<Json, Option<String>> {
    if !crate::anthropic_schema::supports_native_format(model) {
        return Err(None);
    }
    let adapted = crate::anthropic_schema::native_schema(schema).map_err(|problem| {
        Some(format!(
            "structured output: {problem}, which {model} cannot take as native structured output; the schema was sent in the system prompt and the answer is checked against it"
        ))
    })?;
    Ok(json!({"type": "json_schema", "schema": adapted}))
}

/// Kind of an open content block.
#[derive(Debug)]
enum Block {
    Text,
    ToolUse { call_index: usize },
    Thinking { thinking: String, signature: String },
    RedactedThinking { data: String },
    Other,
}

/// Decodes Messages API stream events.
#[derive(Debug, Default)]
pub(crate) struct AnthropicDecoder {
    blocks: HashMap<u64, Block>,
    tool_calls: usize,
    usage: Usage,
    /// The `input_tokens` of the call: what the cache neither served nor stored.
    uncached_input: u64,
    /// Completed thinking blocks, replayed as provider state.
    thinking: Vec<Json>,
}

fn unknown_block(delta_type: &str, index: u64) -> LlmError {
    LlmError::Decode(format!("`{delta_type}` for content block {index}, which is not an open block of that kind"))
}

fn stop_reason(s: &str) -> FinishReason {
    match s {
        "end_turn" | "stop_sequence" => FinishReason::Stop,
        "max_tokens" => FinishReason::Length,
        "tool_use" => FinishReason::ToolCalls,
        "refusal" => FinishReason::ContentFilter,
        other => FinishReason::Other(other.to_owned()),
    }
}

impl AnthropicDecoder {
    fn usage_delta(&mut self, usage: &Json) -> ChatDelta {
        // The input of a call is what was read from the cache and written to it, plus the rest.
        let read = usage.get("cache_read_input_tokens").and_then(Json::as_u64);
        let written = usage.get("cache_creation_input_tokens").and_then(Json::as_u64);
        if let Some(n) = read {
            self.usage.cache_read_tokens = u32::try_from(n).unwrap_or(u32::MAX);
        }
        if let Some(n) = written {
            self.usage.cache_write_tokens = u32::try_from(n).unwrap_or(u32::MAX);
        }
        if let Some(n) = usage.get("input_tokens").and_then(Json::as_u64) {
            self.usage.prompt_tokens = n;
            self.uncached_input = n;
        }
        if read.is_some() || written.is_some() || usage.get("input_tokens").is_some() {
            self.usage.prompt_tokens = self
                .uncached_input
                .saturating_add(u64::from(self.usage.cache_read_tokens))
                .saturating_add(u64::from(self.usage.cache_write_tokens));
        }
        if let Some(n) = usage.get("output_tokens").and_then(Json::as_u64) {
            self.usage.completion_tokens = n;
        }
        self.usage.total_tokens = self.usage.prompt_tokens.saturating_add(self.usage.completion_tokens);
        ChatDelta::Usage(self.usage)
    }
}

impl SseDecoder for AnthropicDecoder {
    fn decode(&mut self, event: SseEvent) -> Result<Decoded, LlmError> {
        if event.data.trim().is_empty() {
            return Ok(Decoded::default());
        }
        let v: Json =
            serde_json::from_str(&event.data).map_err(|e| LlmError::Decode(format!("{e}: {}", event.data)))?;
        let kind = v.get("type").and_then(Json::as_str).unwrap_or_default();
        let index = v.get("index").and_then(Json::as_u64).unwrap_or(0);
        let mut out = Vec::new();
        match kind {
            "message_start" => {
                if let Some(u) = v.get("message").and_then(|m| m.get("usage")) {
                    out.push(self.usage_delta(u));
                }
            }
            "content_block_start" => {
                let block = v.get("content_block").cloned().unwrap_or(Json::Null);
                let block_type = block.get("type").and_then(Json::as_str).unwrap_or_default();
                let state = match block_type {
                    "text" => {
                        if let Some(t) = block.get("text").and_then(Json::as_str).filter(|t| !t.is_empty()) {
                            out.push(ChatDelta::Text(t.to_owned()));
                        }
                        Block::Text
                    }
                    "tool_use" => {
                        let call_index = self.tool_calls;
                        self.tool_calls += 1;
                        // Some servers send the full input up front; it is normally `{}` followed by deltas.
                        let initial = block
                            .get("input")
                            .filter(|i| i.as_object().is_some_and(|o| !o.is_empty()))
                            .map(Json::to_string)
                            .unwrap_or_default();
                        out.push(ChatDelta::ToolCall {
                            index: call_index,
                            id: block.get("id").and_then(Json::as_str).map(str::to_owned),
                            name: block.get("name").and_then(Json::as_str).map(str::to_owned),
                            arguments: initial,
                        });
                        Block::ToolUse { call_index }
                    }
                    "thinking" => Block::Thinking {
                        thinking: block.get("thinking").and_then(Json::as_str).unwrap_or_default().to_owned(),
                        signature: block.get("signature").and_then(Json::as_str).unwrap_or_default().to_owned(),
                    },
                    "redacted_thinking" => Block::RedactedThinking {
                        data: block.get("data").and_then(Json::as_str).unwrap_or_default().to_owned(),
                    },
                    _ => Block::Other,
                };
                self.blocks.insert(index, state);
            }
            "content_block_delta" => {
                let delta = v.get("delta").cloned().unwrap_or(Json::Null);
                let delta_type = delta.get("type").and_then(Json::as_str).unwrap_or_default();
                let field = |name: &str| delta.get(name).and_then(Json::as_str).unwrap_or_default().to_owned();
                match (delta_type, self.blocks.get_mut(&index)) {
                    ("text_delta", _) => out.push(ChatDelta::Text(field("text"))),
                    ("input_json_delta", Some(Block::ToolUse { call_index })) => out.push(ChatDelta::ToolCall {
                        index: *call_index,
                        id: None,
                        name: None,
                        arguments: field("partial_json"),
                    }),
                    ("input_json_delta", _) => return Err(unknown_block(delta_type, index)),
                    ("thinking_delta", Some(Block::Thinking { thinking, .. })) => {
                        let t = field("thinking");
                        thinking.push_str(&t);
                        out.push(ChatDelta::Reasoning(t));
                    }
                    ("thinking_delta", _) => out.push(ChatDelta::Reasoning(field("thinking"))),
                    ("signature_delta", Some(Block::Thinking { signature, .. })) => {
                        signature.push_str(&field("signature"))
                    }
                    // A lost signature would make the next turn fail; report it now.
                    ("signature_delta", _) => return Err(unknown_block(delta_type, index)),
                    _ => {} // citations and future delta types carry nothing we use
                }
            }
            "content_block_stop" => match self.blocks.remove(&index) {
                Some(Block::Thinking { thinking, signature }) => {
                    self.thinking.push(json!({"type": "thinking", "thinking": thinking, "signature": signature}));
                }
                Some(Block::RedactedThinking { data }) => {
                    self.thinking.push(json!({"type": "redacted_thinking", "data": data}));
                }
                _ => {}
            },
            "message_delta" => {
                if let Some(reason) = v.get("delta").and_then(|d| d.get("stop_reason")).and_then(Json::as_str) {
                    out.push(ChatDelta::Finish(stop_reason(reason)));
                }
                if let Some(u) = v.get("usage") {
                    out.push(self.usage_delta(u));
                }
            }
            "message_stop" => {
                if !self.thinking.is_empty() {
                    out.push(ChatDelta::ProviderState(Json::Array(std::mem::take(&mut self.thinking))));
                }
                return Ok(Decoded::done(out));
            }
            "error" => {
                let err = v.get("error").cloned().unwrap_or(Json::Null);
                let message = err.get("message").and_then(Json::as_str).unwrap_or("stream error").to_owned();
                let err_type = err.get("type").and_then(Json::as_str).unwrap_or_default();
                return Err(match err_type {
                    "overloaded_error" | "api_error" => LlmError::Server { status: 529, message },
                    "billing_error" => LlmError::Quota(message),
                    "rate_limit_error" => LlmError::RateLimit { message, retry_after_ms: None },
                    "authentication_error" | "permission_error" => LlmError::Auth(message),
                    _ => LlmError::BadRequest(message),
                });
            }
            _ => {} // ping and future event types
        }
        Ok(Decoded::deltas(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sse::SseParser;
    use crate::types::{ToolCall, collect};
    use graphrt_core::tool::ToolSpec;

    #[test]
    fn body_shape() {
        let mut assistant = Message::assistant("let me check");
        assistant.tool_calls = vec![ToolCall { id: "tu1".into(), name: "get".into(), arguments: "{\"a\":1}".into() }];
        assistant.provider_state = Some(json!([{"type": "thinking", "thinking": "t", "signature": "s"}]));
        let mut req = ChatRequest::new(
            "claude-sonnet",
            vec![
                Message::system("be brief"),
                Message::user("hi"),
                Message {
                    role: Role::User,
                    content: vec![ContentPart::Image { url: "data:image/png;base64,AAAA".into(), detail: None }],
                    tool_calls: vec![],
                    tool_call_id: None,
                    provider_state: None,
                },
                assistant,
                Message::tool("tu1", "42"),
                Message::tool("tu2", "43"),
            ],
        );
        req.tools = vec![ToolSpec {
            name: "get".into(),
            description: "d".into(),
            parameters: json!({"type": "object"}),
            effects: Vec::new(),
        }];
        req.tool_choice = Some(ToolChoice::Required);
        req.stop = vec!["END".into()];
        req.response_format = Some(ResponseFormat::JsonObject);
        let body = build_body(&req).unwrap();
        assert_eq!(body["max_tokens"], DEFAULT_MAX_TOKENS);
        assert!(body["system"].as_str().unwrap().starts_with("be brief"));
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3, "consecutive user turns and tool results are merged");
        assert_eq!(msgs[0]["content"][1]["source"]["type"], "base64");
        assert_eq!(msgs[0]["content"][1]["source"]["media_type"], "image/png");
        assert_eq!(msgs[1]["content"][0]["type"], "thinking");
        assert_eq!(msgs[1]["content"][2]["input"]["a"], 1);
        assert_eq!(msgs[2]["content"][1]["tool_use_id"], "tu2");
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
        assert_eq!(body["tool_choice"]["type"], "any");
        assert_eq!(body["stop_sequences"][0], "END");
    }

    #[test]
    fn tool_images_are_sent_inside_the_tool_result() {
        let mut assistant = Message::assistant("");
        assistant.tool_calls = vec![ToolCall { id: "tu1".into(), name: "screenshot".into(), arguments: "{}".into() }];
        let req = ChatRequest::new(
            "claude-sonnet",
            vec![
                Message::user("look"),
                assistant,
                Message::tool_with_images(
                    "tu1",
                    "1280x800",
                    ["data:image/png;base64,AAAA".to_owned(), "https://x/a.jpg".to_owned()],
                ),
            ],
        );
        let body = build_body(&req).unwrap();
        assert_eq!(
            body["messages"][2],
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "tu1", "content": [
                {"type": "text", "text": "1280x800"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}},
                {"type": "image", "source": {"type": "url", "url": "https://x/a.jpg"}}
            ]}]})
        );
        // Without images the content stays a plain string.
        let req = ChatRequest::new("m", vec![Message::user("x"), req.messages[1].clone(), Message::tool("tu1", "ok")]);
        assert_eq!(build_body(&req).unwrap()["messages"][2]["content"][0]["content"], "ok");
    }

    const FIXTURE: &str = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"hmm\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: ping\ndata: {\"type\":\"ping\"}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"get\",\"input\":{}}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"a\\\":\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"2}\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":20}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );

    #[tokio::test]
    async fn decode_recorded_stream() {
        let (deltas, done) = decode_all(FIXTURE);
        assert!(done);
        let deltas: Vec<Result<ChatDelta, LlmError>> = deltas.into_iter().map(Ok).collect();
        let r = collect(Box::pin(futures::stream::iter(deltas)), |_| {}).await.unwrap();
        assert_eq!(r.text, "Hi");
        assert_eq!(r.reasoning, "hmm");
        assert_eq!(
            r.tool_calls,
            vec![ToolCall { id: "tu_1".into(), name: "get".into(), arguments: "{\"a\":2}".into() }]
        );
        assert_eq!(
            r.usage,
            Usage { prompt_tokens: 10, completion_tokens: 20, total_tokens: 30, cost_micros: 0, ..Default::default() }
        );
        assert_eq!(r.finish_reason, Some(FinishReason::ToolCalls));
        assert_eq!(r.provider_state, Some(json!([{"type": "thinking", "thinking": "hmm", "signature": "sig"}])));
        // The provider state is replayed into the next request.
        let body = build_body(&ChatRequest::new("m", vec![r.to_message()])).unwrap();
        assert_eq!(body["messages"][0]["content"][0]["signature"], "sig");
    }

    /// Decode a fixture; returns the deltas and whether `message_stop` was seen.
    fn decode_all(fixture: &str) -> (Vec<ChatDelta>, bool) {
        let mut parser = SseParser::new();
        let mut decoder = AnthropicDecoder::default();
        let mut deltas = Vec::new();
        for ev in parser.push(fixture.as_bytes()).unwrap() {
            let d = decoder.decode(ev).unwrap();
            deltas.extend(d.deltas);
            if d.done {
                return (deltas, true);
            }
        }
        (deltas, false)
    }

    #[test]
    fn stream_without_message_stop_is_truncated() {
        let cut = FIXTURE.split("event: message_delta").next().unwrap();
        let (_, done) = decode_all(cut);
        assert!(!done);
        let mut decoder = AnthropicDecoder::default();
        let err = decoder.end_of_stream().unwrap_err();
        assert!(matches!(err, LlmError::Network(_)) && err.is_retryable());
    }

    #[test]
    fn deltas_for_unknown_blocks_are_errors() {
        let mut d = AnthropicDecoder::default();
        let ev = SseEvent {
            data: "{\"type\":\"content_block_delta\",\"index\":4,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}".into(),
            ..SseEvent::default()
        };
        assert!(matches!(d.decode(ev), Err(LlmError::Decode(_))));
    }

    fn schema_request(model: &str, schema: Json) -> ChatRequest {
        ChatRequest::new(model, vec![Message::system("be brief"), Message::user("x")])
            .with_response_format(ResponseFormat::JsonSchema { name: "out".into(), schema, strict: false })
    }

    fn person() -> Json {
        json!({"type": "object", "required": ["name"], "properties": {
            "name": {"type": "string"}, "age": {"type": "integer", "minimum": 0}
        }})
    }

    #[test]
    fn a_schema_goes_in_output_config_for_models_that_take_it() {
        let (body, warning) = build_body_with(&schema_request("claude-opus-5-5", person()), false).unwrap();
        assert_eq!(warning, None);
        assert_eq!(body["system"], "be brief", "the system prompt is left as written");
        let format = &body["output_config"]["format"];
        assert_eq!(format["type"], "json_schema");
        assert_eq!(format["schema"]["additionalProperties"], false);
        assert_eq!(format["schema"]["properties"]["age"]["description"], "(minimum: 0)");
        assert!(format.get("name").is_none(), "the format takes only `type` and `schema`");
    }

    #[test]
    fn older_models_get_the_schema_in_the_system_prompt() {
        let (body, warning) = build_body_with(&schema_request("claude-sonnet-4-5", person()), false).unwrap();
        assert_eq!(warning, None, "the prompt is the only way for this model");
        assert!(body.get("output_config").is_none());
        let system = body["system"].as_str().unwrap();
        assert!(system.starts_with("be brief") && system.contains("\"minimum\":0"), "{system}");
    }

    #[test]
    fn a_schema_the_api_would_refuse_goes_in_the_system_prompt_with_a_warning() {
        let schema = json!({"type": "object"});
        let (body, warning) = build_body_with(&schema_request("claude-opus-5-5", schema), false).unwrap();
        assert!(body.get("output_config").is_none());
        assert!(body["system"].as_str().unwrap().contains("JSON Schema"));
        let warning = warning.unwrap();
        assert!(warning.contains("lists no properties") && warning.contains("claude-opus-5-5"), "{warning}");
    }

    #[test]
    fn an_output_format_of_the_extra_parameters_is_kept_and_merged_with_effort() {
        let custom = json!({"type": "json_schema", "schema": {"type": "object", "properties": {}, "additionalProperties": false}});
        let req = schema_request("claude-opus-5-5", person()).with_effort("high").with_extra(
            "output_config",
            json!({"format": custom, "effort": "low", "task_budget": {"type": "tokens", "total": 20000}}),
        );
        let body = build_body(&req).unwrap();
        assert_eq!(body["output_config"]["format"], custom);
        assert_eq!(body["output_config"]["effort"], "high", "the request's own effort wins");
        assert_eq!(body["output_config"]["task_budget"]["total"], 20000);
        assert_eq!(body["system"], "be brief");
    }

    #[test]
    fn effort_is_sent_in_output_config_and_checked() {
        let req = ChatRequest::new("claude-opus-5-5", vec![Message::user("x")]).with_effort("xhigh");
        let body = build_body(&req).unwrap();
        assert_eq!(body["output_config"], json!({"effort": "xhigh"}));
        assert!(body.get("effort").is_none());
        let bad = ChatRequest::new("claude-opus-5-5", vec![Message::user("x")]).with_effort("extreme");
        match build_body(&bad) {
            Err(LlmError::Config(message)) => assert!(message.contains("low, medium, high, xhigh, max"), "{message}"),
            other => panic!("expected a config error, got {other:?}"),
        }
        let plain = build_body(&ChatRequest::new("claude-opus-5-5", vec![Message::user("x")])).unwrap();
        assert!(plain.get("output_config").is_none());
    }

    #[test]
    fn native_format_keeps_tools_and_thinking() {
        let req = schema_request("claude-sonnet-5-5", person())
            .with_tools(vec![ToolSpec {
                name: "lookup".into(),
                description: "d".into(),
                parameters: json!({"type": "object"}),
                effects: Vec::new(),
            }])
            .with_tool_choice(ToolChoice::Auto)
            .with_extra("thinking", json!({"type": "adaptive"}));
        let body = build_body(&req).unwrap();
        assert_eq!(body["tools"][0]["name"], "lookup");
        assert_eq!(body["tool_choice"]["type"], "auto");
        assert_eq!(body["thinking"]["type"], "adaptive");
        assert_eq!(body["stream"], true);
        assert_eq!(body["output_config"]["format"]["type"], "json_schema");
    }

    #[test]
    fn malformed_tool_arguments_are_not_replayed_as_empty_input() {
        let mut assistant = Message::assistant("");
        assistant.tool_calls = vec![ToolCall { id: "t".into(), name: "get".into(), arguments: "{\"a\":".into() }];
        let req = ChatRequest::new("m", vec![Message::user("x"), assistant, Message::tool("t", "r")]);
        assert!(matches!(build_body(&req), Err(LlmError::Config(_))));
    }

    #[test]
    fn final_turn_keeps_tools_with_choice_none() {
        let req = ChatRequest::new("m", vec![Message::user("x")])
            .with_tools(vec![ToolSpec {
                name: "t".into(),
                description: "d".into(),
                parameters: json!({}),
                effects: Vec::new(),
            }])
            .with_tool_choice(ToolChoice::None);
        let body = build_body(&req).unwrap();
        assert_eq!(body["tool_choice"]["type"], "none");
        assert_eq!(body["tools"][0]["name"], "t");
    }

    #[test]
    fn error_event() {
        let mut d = AnthropicDecoder::default();
        let ev = SseEvent {
            data: "{\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}".into(),
            ..SseEvent::default()
        };
        let err = d.decode(ev).unwrap_err();
        assert!(err.is_retryable());
    }

    #[test]
    fn forced_final_turn_puts_the_instruction_in_the_system_prompt() {
        let req = crate::nodes::common::final_turn_request_for_tests();
        let body = build_body(&req).unwrap();
        let system = body["system"].to_string();
        assert!(system.contains("helpful assistant") && system.contains("cannot call any more tools"), "{system}");
        let messages = body["messages"].as_array().unwrap();
        let roles: Vec<&str> = messages.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["user", "assistant", "user"], "roles still alternate");
        assert_eq!(messages[2]["content"][0]["type"], "tool_result");
        assert_eq!(body["tool_choice"]["type"], "none");
        assert_eq!(body["tools"][0]["name"], "get_weather");
        let _ = crate::nodes::common::FINAL_TURN_INSTRUCTION;
    }

    #[test]
    fn a_long_system_prompt_is_marked_for_the_cache_and_a_short_one_is_not() {
        let long = "rule. ".repeat(1_000);
        let mut req = ChatRequest::new("m", vec![Message::user("hi")]);
        req.messages.insert(0, Message::system(long.clone()));

        let cached = build_body_with(&req, true).unwrap().0;
        assert_eq!(cached["system"][0]["type"], "text");
        assert_eq!(cached["system"][0]["text"].as_str().unwrap().trim_end(), long.trim_end());
        assert_eq!(cached["system"][0]["cache_control"]["type"], "ephemeral");

        assert!(build_body_with(&req, false).unwrap().0["system"].is_string(), "off: one string as before");
        let mut short = ChatRequest::new("m", vec![Message::user("hi")]);
        short.messages.insert(0, Message::system("be brief"));
        assert_eq!(build_body_with(&short, true).unwrap().0["system"], "be brief");
    }

    #[test]
    fn cache_tokens_are_counted_in_the_prompt_and_reported_apart() {
        let mut d = AnthropicDecoder::default();
        let start = SseEvent {
            data: "{\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":120,\"output_tokens\":1,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":23000}}}".into(),
            ..SseEvent::default()
        };
        d.decode(start).unwrap();
        let end = SseEvent {
            data: "{\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":300}}".into(),
            ..SseEvent::default()
        };
        d.decode(end).unwrap();
        assert_eq!(d.usage.prompt_tokens, 23_120);
        assert_eq!(d.usage.cache_read_tokens, 23_000);
        assert_eq!(d.usage.cache_write_tokens, 0);
        assert_eq!(d.usage.completion_tokens, 300);
        assert_eq!(d.usage.total_tokens, 23_420);
    }
}
