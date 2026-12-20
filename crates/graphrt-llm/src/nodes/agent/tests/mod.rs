//! Tests of the `agent` node, one module per concern. The fixtures every one of them uses are here.

use std::collections::HashSet;
use std::sync::Arc;

use futures::future::BoxFuture;
use graphrt_core::dsl::NodeDoc;
use graphrt_core::node::{NodeOutcome, NodeResult};
use graphrt_core::tool::{ToolCallContext, ToolImage, ToolOutput, ToolRegistry, ToolRuntime, ToolSpec};
use graphrt_core::value::Value;
use graphrt_core::{Node, NodeContext, NodeOutput};
use serde_json::{Value as Json, json};

use crate::types::{ContentPart, FinishReason, Message, Role, ToolChoice};

use super::AgentNode;
use crate::mock::MockModel;
use crate::registry::ModelRegistry;
use graphrt_core::event::Event;
use graphrt_core::node::Resume;
use graphrt_core::tool::{ToolEffect, ToolError};
use graphrt_core::{Services, VariablePool};
use std::sync::Mutex;

/// Tools: `add {a, b}` and `fail {}`.
#[derive(Debug, Default)]
struct MathTools {
    calls: Mutex<Vec<String>>,
}

impl ToolRuntime for MathTools {
    fn list(&self) -> BoxFuture<'_, Result<Vec<ToolSpec>, ToolError>> {
        Box::pin(async {
            Ok(vec![
                ToolSpec {
                    name: "add".into(),
                    description: "add numbers".into(),
                    parameters: json!({"type": "object"}),
                    effects: Vec::new(),
                },
                ToolSpec {
                    name: "fail".into(),
                    description: "always fails".into(),
                    parameters: json!({"type": "object"}),
                    effects: Vec::new(),
                },
            ])
        })
    }

    fn call<'a>(
        &'a self,
        name: &'a str,
        arguments: Json,
        _context: &'a ToolCallContext,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        self.calls.lock().unwrap().push(name.to_owned());
        Box::pin(async move {
            match name {
                "add" => {
                    let a = arguments["a"].as_i64().unwrap_or(0);
                    let b = arguments["b"].as_i64().unwrap_or(0);
                    Ok(ToolOutput::text((a + b).to_string()))
                }
                _ => Err(ToolError { tool: name.to_owned(), message: "broken".into() }),
            }
        })
    }
}

/// Tools: `screenshot {}` (one PNG), `bad_image {}` (an unsupported type).
#[derive(Debug, Default)]
struct ScreenTools;

impl ToolRuntime for ScreenTools {
    fn list(&self) -> BoxFuture<'_, Result<Vec<ToolSpec>, ToolError>> {
        let spec = |name: &str| ToolSpec {
            name: name.into(),
            description: "d".into(),
            parameters: json!({}),
            effects: Vec::new(),
        };
        Box::pin(async move { Ok(vec![spec("screenshot"), spec("bad_image"), spec("chart"), spec("broken_chart")]) })
    }

    fn call<'a>(
        &'a self,
        name: &'a str,
        _arguments: Json,
        _context: &'a ToolCallContext,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            Ok(match name {
                "screenshot" => ToolOutput::text("800x600").with_image(ToolImage::png("aGVsbG8=")),
                "chart" => ToolOutput {
                    text: "Chart shown".into(),
                    data: Value::from_json(json!({"$ui": "chart", "version": 1, "type": "bar"})),
                    ..ToolOutput::default()
                },
                "broken_chart" => {
                    ToolOutput { data: Value::from_json(json!({"$ui": "chart"})), ..ToolOutput::error("bad chart") }
                }
                _ => ToolOutput::text("odd")
                    .with_image(ToolImage::Base64 { media_type: "image/bmp".into(), data_base64: "aGVs".into() }),
            })
        })
    }
}

struct Setup {
    model: Arc<MockModel>,
    tools: Arc<MathTools>,
    shop: Arc<ShopTools>,
    events: Arc<Mutex<Vec<Event>>>,
}

fn setup(responses: Vec<Vec<crate::ChatDelta>>) -> Setup {
    Setup {
        model: Arc::new(MockModel::new(responses)),
        tools: Arc::new(MathTools::default()),
        shop: Arc::new(ShopTools::default()),
        events: Arc::default(),
    }
}

/// Tools declaring effects: `lookup` reads, `notify` sends, `refund` pays, `update` writes.
#[derive(Debug, Default)]
struct ShopTools {
    calls: Mutex<Vec<String>>,
}

impl ToolRuntime for ShopTools {
    fn list(&self) -> BoxFuture<'_, Result<Vec<ToolSpec>, ToolError>> {
        let spec = |name: &str, effect: ToolEffect| {
            ToolSpec::new(name, name, json!({"type": "object"})).with_effects(vec![effect])
        };
        let tools = vec![
            spec("lookup", ToolEffect::Read),
            spec("notify", ToolEffect::Send),
            spec("refund", ToolEffect::Pay),
            spec("update", ToolEffect::Write),
        ];
        Box::pin(async move { Ok(tools) })
    }

    fn call<'a>(
        &'a self,
        name: &'a str,
        _arguments: Json,
        _context: &'a ToolCallContext,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        self.calls.lock().unwrap().push(name.to_owned());
        Box::pin(async move { Ok(ToolOutput::text("ok")) })
    }
}

fn ctx(s: &Setup) -> NodeContext {
    let mut tool_registry = ToolRegistry::new();
    tool_registry.add("math", Arc::clone(&s.tools) as Arc<dyn ToolRuntime>);
    tool_registry.add("screen", Arc::new(ScreenTools) as Arc<dyn ToolRuntime>);
    tool_registry.add("shop", Arc::clone(&s.shop) as Arc<dyn ToolRuntime>);
    let services = Services::new()
        .with(ModelRegistry::new().with("openai", Arc::clone(&s.model) as Arc<dyn crate::ChatModel>))
        .with(tool_registry);
    let mut pool = VariablePool::new();
    pool.insert("sys", "query", Value::from("what is 2+3?"));
    let events = Arc::clone(&s.events);
    NodeContext::for_test("agent", pool)
        .with_services(Arc::new(services))
        .with_sink(Arc::new(move |e| events.lock().unwrap().push(e)))
}

fn agent(extra: Json) -> AgentNode {
    let mut config = json!({
        "model": {"provider": "openai", "name": "gpt"},
        "instruction": "You are a calculator.",
        "tools": ["math/*"],
    });
    if let (Some(c), Json::Object(e)) = (config.as_object_mut(), extra) {
        c.extend(e);
    }
    AgentNode::from_doc(&NodeDoc::new("agent", "agent", config)).unwrap()
}

fn completed(r: NodeResult) -> NodeOutput {
    match r.unwrap() {
        NodeOutcome::Completed(o) => o,
        NodeOutcome::Paused(p) => panic!("unexpected pause: {p:?}"),
    }
}

mod approval;
mod config;
#[cfg(feature = "context")]
mod context;
#[cfg(feature = "tool-files")]
mod files;
mod limits;
#[cfg(any(feature = "memory", all(feature = "context", feature = "skills")))]
mod log;
mod streaming;
mod tool_context;
mod tools;
