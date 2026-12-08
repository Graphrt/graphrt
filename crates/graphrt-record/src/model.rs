//! Model calls, recorded and replayed. The streamed deltas are the ones the
//! per request cassettes of `graphrt_llm::replay` use.

use std::sync::Arc;
use std::time::Instant;

use futures::StreamExt;
use futures::future::BoxFuture;
use graphrt_llm::LlmError;
use graphrt_llm::registry::ModelRegistry;
use graphrt_llm::replay::{CassetteDelta, normalize_request};
use graphrt_llm::types::{ChatDelta, ChatModel, ChatRequest, ChatStream};
use serde_json::{Value as Json, json};

use crate::format::{Kind, millis};
use crate::scope;
use crate::session::{Lookup, Mode, Session};

/// Wrap every provider of `registry`, and stand in for the providers the
/// recording has calls of but the run does not have (a replay without API keys).
pub fn instrument_models(registry: &mut ModelRegistry, session: &Arc<Session>) {
    let names: Vec<String> = registry.names().map(str::to_owned).collect();
    for name in names {
        if let Ok(model) = registry.get(&name) {
            let wrapped = RecordingModel { provider: name.clone(), inner: Some(model), session: Arc::clone(session) };
            registry.add(name, Arc::new(wrapped));
        }
    }
    for provider in session.targets(Kind::Model) {
        if !registry.has(&provider) {
            let stand_in = RecordingModel { provider: provider.clone(), inner: None, session: Arc::clone(session) };
            registry.add(provider, Arc::new(stand_in));
        }
    }
}

#[derive(Debug)]
struct RecordingModel {
    provider: String,
    /// `None` for a provider the recording has and this run does not.
    inner: Option<Arc<dyn ChatModel>>,
    session: Arc<Session>,
}

impl ChatModel for RecordingModel {
    fn chat(&self, request: ChatRequest) -> BoxFuture<'_, Result<ChatStream, LlmError>> {
        Box::pin(async move {
            let node = scope::current();
            let node = node.as_deref();
            let input = normalize_request(&request)?;
            let mode = self.session.mode();
            if mode.serves() {
                match self.session.lookup(Kind::Model, &self.provider, node, &input) {
                    Lookup::Hit(entry) => return replay(entry.output.as_ref()),
                    Lookup::Miss(message) if mode == Mode::Replay => {
                        return Err(LlmError::Config(self.session.miss(message)));
                    }
                    Lookup::Miss(_) => {}
                }
            }
            let Some(inner) = &self.inner else {
                return Err(LlmError::Config(format!(
                    "replay: model provider `{}` is not configured in this run, so a call the recording does not have cannot be made",
                    self.provider
                )));
            };
            let started = Instant::now();
            let stream = inner.chat(request).await?;
            Ok(record_stream(
                stream,
                Pending {
                    session: Arc::clone(&self.session),
                    provider: self.provider.clone(),
                    node: node.map(str::to_owned),
                    input,
                    started,
                },
            ))
        })
    }

    fn param_dialect(&self) -> Option<graphrt_llm::params::ParamDialect> {
        self.inner.as_ref().and_then(|inner| inner.param_dialect())
    }
}

fn replay(output: Option<&Json>) -> Result<ChatStream, LlmError> {
    let deltas = output.and_then(|o| o.get("deltas")).cloned().unwrap_or(Json::Null);
    let deltas: Vec<CassetteDelta> = serde_json::from_value(deltas)
        .map_err(|e| LlmError::Config(format!("replay: a recorded model call is malformed: {e}")))?;
    Ok(Box::pin(futures::stream::iter(deltas.into_iter().map(|d| Ok(d.into_delta())))))
}

struct Pending {
    session: Arc<Session>,
    provider: String,
    node: Option<String>,
    input: Json,
    started: Instant,
}

struct State {
    inner: ChatStream,
    pending: Option<Pending>,
    deltas: Vec<CassetteDelta>,
}

/// Pass the deltas through while collecting them, and write the call when the
/// stream ends cleanly. A failed or cut stream is not recorded; a write
/// failure is the stream's last item, never silent.
fn record_stream(inner: ChatStream, pending: Pending) -> ChatStream {
    let state = State { inner, pending: Some(pending), deltas: Vec::new() };
    Box::pin(futures::stream::unfold(state, |mut state| async move {
        match state.inner.next().await {
            Some(Ok(delta)) => {
                state.deltas.extend(CassetteDelta::from_delta(&delta));
                Some((Ok::<ChatDelta, LlmError>(delta), state))
            }
            Some(Err(error)) => {
                state.pending = None;
                Some((Err(error), state))
            }
            None => {
                let pending = state.pending.take()?;
                let output = json!({"deltas": serde_json::to_value(&state.deltas).unwrap_or(Json::Null)});
                match pending.session.record_timed(
                    Kind::Model,
                    &pending.provider,
                    pending.node.as_deref(),
                    &pending.input,
                    Ok(&output),
                    millis(pending.started),
                ) {
                    Ok(()) => None,
                    Err(error) => Some((Err(LlmError::Config(error.to_string())), state)),
                }
            }
        }
    }))
}
