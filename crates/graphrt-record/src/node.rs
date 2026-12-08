//! Nodes that call out on their own (an HTTP request, a plugin node), recorded
//! and replayed whole.
//!
//! A node is the unit that is recorded: its input is its type, its
//! configuration and the values it reads from the run (what
//! [`Node::inputs`] lists), its output is what it returned. Every other node
//! is only scoped, so the model and tool calls it makes know which node made them.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Instant;

use futures::future::BoxFuture;
use graphrt_core::dsl::NodeDoc;
use graphrt_core::event::Usage;
use graphrt_core::node::{Node, NodeContext, NodeError, NodeOutcome, NodeOutput, NodeResult, NodeRole, Registry};
use graphrt_core::{Selector, Value};
use serde_json::{Map, Value as Json, json};

use crate::format::{Kind, millis};
use crate::scope;
use crate::session::{Lookup, Mode, Session};

/// Decorate every node kind of `registry`: all are scoped (their calls know
/// their node), those in `recorded` are recorded and replayed whole.
pub fn instrument_registry(registry: &mut Registry, session: &Arc<Session>, recorded: &BTreeSet<String>) {
    let kinds: Vec<String> = registry.kinds().map(str::to_owned).collect();
    let recorded = Arc::new(recorded.clone());
    for kind in kinds {
        let session = Arc::clone(session);
        let recorded = Arc::clone(&recorded);
        registry.wrap_kind(&kind, move |doc: &NodeDoc, inner| {
            let record = recorded.contains(&doc.kind);
            Arc::new(RecordedNode {
                inner,
                session: Arc::clone(&session),
                kind: doc.kind.clone(),
                config: Json::Object(doc.config.clone()),
                record,
            })
        });
    }
}

#[derive(Debug)]
struct RecordedNode {
    inner: Arc<dyn Node>,
    session: Arc<Session>,
    kind: String,
    config: Json,
    record: bool,
}

impl Node for RecordedNode {
    fn role(&self) -> NodeRole {
        self.inner.role()
    }

    fn run(&self, ctx: NodeContext) -> BoxFuture<'_, NodeResult> {
        let id = Arc::clone(&ctx.node_id);
        // A node wrapped twice (a registry that was instrumented again) records once.
        let record = self.record && !scope::inside_recorded_node();
        Box::pin(scope::within(id, self.record, self.run_scoped(ctx, record)))
    }

    fn inputs(&self) -> Vec<Selector> {
        self.inner.inputs()
    }

    fn branch_handles(&self) -> Option<Vec<String>> {
        self.inner.branch_handles()
    }

    fn tracks_turns(&self) -> bool {
        self.inner.tracks_turns()
    }
}

impl RecordedNode {
    async fn run_scoped(&self, ctx: NodeContext, record: bool) -> NodeResult {
        if !record {
            return self.inner.run(ctx).await;
        }
        let node = ctx.node_id.to_string();
        let input = self.input_of(&ctx);
        if self.session.mode().serves() {
            match self.session.lookup(Kind::Node, &self.kind, Some(&node), &input) {
                Lookup::Hit(entry) => return decode_outcome(entry.output.as_ref(), entry.error.as_ref()),
                Lookup::Miss(message) if self.session.mode() == Mode::Replay => {
                    return Err(NodeError::fatal("replay_miss", self.session.miss(message)));
                }
                Lookup::Miss(_) => {}
            }
        }
        let started = Instant::now();
        let outcome = self.inner.run(ctx).await;
        let ms = millis(started);
        let written = match &outcome {
            Ok(NodeOutcome::Completed(output)) => {
                self.session.record_timed(Kind::Node, &self.kind, Some(&node), &input, Ok(&encode_output(output)), ms)
            }
            Err(error) => {
                self.session.record_timed(Kind::Node, &self.kind, Some(&node), &input, Err(&encode_error(error)), ms)
            }
            // A node that waits for a person is not a call that can be replayed.
            Ok(NodeOutcome::Paused(_)) => Ok(()),
        };
        written.map_err(|e| NodeError::fatal("recording", e.to_string()))?;
        outcome
    }

    /// The type, the configuration and the values the node reads.
    fn input_of(&self, ctx: &NodeContext) -> Json {
        let mut inputs = Map::new();
        for selector in self.inner.inputs() {
            let Some(value) = ctx.pool.get(&selector) else { continue };
            let slot = inputs.entry(selector.namespace().to_owned()).or_insert_with(|| Json::Object(Map::new()));
            let name = std::iter::once(selector.name())
                .chain(selector.path().iter().map(AsRef::as_ref))
                .collect::<Vec<_>>()
                .join(".");
            if let Json::Object(fields) = slot {
                fields.insert(name, value.to_json());
            }
        }
        json!({"type": self.kind, "config": self.config, "inputs": inputs})
    }
}

fn encode_output(output: &NodeOutput) -> Json {
    let outputs: Map<String, Json> = output.outputs.iter().map(|(k, v)| (k.to_string(), v.to_json())).collect();
    let writes: Vec<Json> = output
        .writes
        .iter()
        .map(|(selector, value)| json!({"selector": selector.parts().iter().map(AsRef::as_ref).collect::<Vec<&str>>(), "value": value.to_json()}))
        .collect();
    let metadata: Map<String, Json> = output.metadata.iter().map(|(k, v)| (k.clone(), v.to_json())).collect();
    let mut out = Map::new();
    out.insert("outputs".into(), Json::Object(outputs));
    if let Some(branch) = &output.branch {
        out.insert("branch".into(), json!(branch));
    }
    if !writes.is_empty() {
        out.insert("writes".into(), Json::Array(writes));
    }
    if let Some(usage) = &output.usage {
        out.insert("usage".into(), serde_json::to_value(usage).unwrap_or(Json::Null));
    }
    if !metadata.is_empty() {
        out.insert("metadata".into(), Json::Object(metadata));
    }
    Json::Object(out)
}

fn encode_error(error: &NodeError) -> Json {
    json!({"kind": error.kind, "message": error.message, "retryable": error.retryable, "retry_after_ms": error.retry_after_ms})
}

fn decode_outcome(output: Option<&Json>, error: Option<&Json>) -> NodeResult {
    if let Some(error) = error {
        let text = |key: &str| error.get(key).and_then(Json::as_str).unwrap_or_default().to_owned();
        let mut failed = NodeError::new(text("kind"), text("message"));
        failed.retryable = error.get("retryable").and_then(Json::as_bool).unwrap_or(false);
        failed.retry_after_ms = error.get("retry_after_ms").and_then(Json::as_u64);
        return Err(failed);
    }
    let invalid =
        |why: &str| NodeError::fatal("replay_invalid", format!("replay: a recorded node call is malformed: {why}"));
    let output = output.ok_or_else(|| invalid("it has neither an output nor an error"))?;
    let mut result = NodeOutput::new();
    if let Some(outputs) = output.get("outputs").and_then(Json::as_object) {
        for (key, value) in outputs {
            result.outputs.insert(key.clone(), Value::from_json(value.clone()));
        }
    }
    result.branch = output.get("branch").and_then(Json::as_str).map(str::to_owned);
    for write in output.get("writes").and_then(Json::as_array).into_iter().flatten() {
        let parts: Vec<&str> =
            write.get("selector").and_then(Json::as_array).into_iter().flatten().filter_map(Json::as_str).collect();
        let selector = Selector::new(parts).map_err(|e| invalid(&e.to_string()))?;
        let value = write.get("value").cloned().unwrap_or(Json::Null);
        result.writes.push((selector, Value::from_json(value)));
    }
    if let Some(usage) = output.get("usage") {
        result.usage = Some(serde_json::from_value::<Usage>(usage.clone()).map_err(|e| invalid(&e.to_string()))?);
    }
    if let Some(metadata) = output.get("metadata").and_then(Json::as_object) {
        for (key, value) in metadata {
            result.metadata.insert(key.clone(), Value::from_json(value.clone()));
        }
    }
    Ok(NodeOutcome::Completed(result))
}
