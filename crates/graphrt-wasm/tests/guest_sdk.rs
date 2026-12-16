//! Modules built by the Rust guest SDK (`sdk/wasm`) of older releases still load and run in this
//! host: ABI version 1 is a stable contract (docs/wasm-plugins.md, docs/stability.md).
//!
//! The fixtures are the `text-tools` example of `sdk/wasm/examples`, built with
//! `cargo build --release --target wasm32-unknown-unknown`:
//!
//! - `text_tools.wasm`: the first release of the SDK (November 2026),
//! - `text_tools_0.6.5.wasm`: the SDK of the 0.6.5 tag,
//! - `text_tools_tools.wasm`: the SDK of this tree, whose example also offers two tools.
//!
//! The CI job `wasm guest SDK` builds the example from this tree again and points
//! `GRAPHRT_GUEST_WASM` at it, so the SDK itself is compiled and run on every change to it.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use graphrt_core::Workflow;
use graphrt_core::engine::{Engine, RunInput};
use graphrt_core::event::Event;
use graphrt_core::graph::Graph;
use graphrt_core::node::{Registry, TokioClock};
use graphrt_core::tool::{ToolCallContext, ToolEffect};
use graphrt_core::value::Value;
use graphrt_wasm::{WasmLimits, WasmPlugin};

const FIRST: &[u8] = include_bytes!("fixtures/text_tools.wasm");
const V0_6_5: &[u8] = include_bytes!("fixtures/text_tools_0.6.5.wasm");
const WITH_TOOLS: &[u8] = include_bytes!("fixtures/text_tools_tools.wasm");

async fn slugify(module: &[u8]) -> Value {
    let plugin = WasmPlugin::load(module, WasmLimits::default()).expect("load");
    let mut registry = Registry::with_builtins();
    plugin.register(&mut registry).expect("register");
    let workflow = Workflow::from_value(serde_json::json!({"graph": {
        "nodes": [
            {"id": "start", "type": "start", "variables": []},
            {"id": "slug", "type": "slugify", "text": "Hello, Old Modules", "separator": "-"},
            {"id": "end", "type": "end", "outputs": [{"variable": "slug", "value_selector": ["slug", "slug"]}]}
        ],
        "edges": [{"source": "start", "target": "slug"}, {"source": "slug", "target": "end"}]
    }}))
    .expect("workflow");
    let graph = Graph::build(workflow, &registry).expect("graph");
    let engine = Engine::new(Arc::new(graph)).with_clock(Arc::new(TokioClock));
    match engine.run_to_end(RunInput::new()).await {
        Event::RunSucceeded { outputs, .. } => outputs.get("slug").cloned().expect("slug output"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn modules_of_older_sdk_releases_run() {
    for (name, module) in [("first release", FIRST), ("0.6.5", V0_6_5), ("tools", WITH_TOOLS)] {
        assert_eq!(slugify(module).await, Value::from("hello-old-modules"), "{name}");
    }
}

#[test]
fn a_module_without_tools_offers_none() {
    for module in [FIRST, V0_6_5] {
        let plugin = WasmPlugin::load(module, WasmLimits::default()).expect("load");
        assert!(plugin.manifest().tools.is_empty());
        assert!(plugin.tools().is_none());
    }
}

async fn check_tools(module: &[u8]) {
    let plugin = WasmPlugin::load(module, WasmLimits::default()).expect("load");
    let tools = plugin.tools().expect("a module with tools");
    let listed = tools.list().await.expect("list");
    let reverse = listed.iter().find(|tool| tool.name == "reverse").expect("reverse");
    assert!(reverse.effects.is_empty(), "no effect declared");
    assert!(!reverse.needs_approval());
    let announce = listed.iter().find(|tool| tool.name == "announce").expect("announce");
    assert_eq!(announce.effects, [ToolEffect::Send]);
    assert!(announce.needs_approval(), "a tool that sends waits for approval");

    let output =
        tools.call("reverse", serde_json::json!({"text": "abc"}), ToolCallContext::empty()).await.expect("call");
    assert_eq!(output.text, "cba");
    let output =
        tools.call("announce", serde_json::json!({"text": "hi"}), ToolCallContext::empty()).await.expect("call");
    assert_eq!(output.text, "announced: hi");
    let refused = tools.call("reverse", serde_json::json!({}), ToolCallContext::empty()).await.unwrap_err();
    assert!(refused.message.contains("`text` is required"), "{refused}");
}

#[tokio::test]
async fn the_tools_of_the_guest_sdk_declare_effects() {
    check_tools(WITH_TOOLS).await;
}

/// The example built from this tree by CI (`GRAPHRT_GUEST_WASM=path/to/text_tools.wasm`).
#[tokio::test]
async fn the_module_built_from_this_tree_works() {
    let Some(path) = std::env::var_os("GRAPHRT_GUEST_WASM") else {
        return;
    };
    let module = std::fs::read(&path).expect("read GRAPHRT_GUEST_WASM");
    assert_eq!(slugify(&module).await, Value::from("hello-old-modules"));
    check_tools(&module).await;
}
