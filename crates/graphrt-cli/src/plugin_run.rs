//! `graphrt plugin run`: one operation of a plugin from the command line.
//!
//! The operation is a node kind of the plugin. It runs as the only node of a
//! generated workflow (`start`, the operation, `end`) on the same engine and
//! plugin host as `graphrt run`, so the manifest's permissions, trust
//! (`--trust-plugin`), limits and `permissions.env` apply exactly as in a
//! workflow. Nothing is skipped to make a test easier.

use std::io::Write;
use std::path::Path;

use futures::StreamExt;
use graphrt_core::engine::RunInput;
use graphrt_core::node::TokioClock;
use graphrt_core::{Engine, Event, Graph, Value, Workflow};
use indexmap::IndexMap;

use crate::args::{PluginArgs, ProjectArgs};
use crate::error::{CliError, EXIT_ABORTED, EXIT_FAILED, EXIT_OK, EXIT_PAUSED};
use crate::extensions::Extensions;
use crate::setup;

/// Id of the generated node that runs the operation.
const NODE_ID: &str = "operation";

/// Fields the node document reads itself: an input of that name would be
/// taken as the node's setting, not the operation's.
const RESERVED: &[&str] = &["id", "type", "title", "parent", "on_error", "retry", "timeout_ms"];

/// What `graphrt plugin run` was asked to do.
#[derive(Debug)]
pub struct Request {
    pub plugin: String,
    pub operation: String,
    pub inputs: Vec<String>,
    pub inputs_json: Option<String>,
    pub timeout_ms: Option<u64>,
    pub plugins: PluginArgs,
    pub project: ProjectArgs,
}

/// Run the operation and print its outputs as one JSON object on stdout.
///
/// @throws CliError - usage (exit 2) for an unknown plugin or operation or bad
///   inputs, failure (exit 1) when the plugin fails to load or the run fails.
pub fn run(request: Request) -> Result<u8, CliError> {
    #[allow(unused_mut)]
    let mut plugins = request.plugins.clone();
    #[cfg(feature = "project")]
    if let Some(found) = crate::project::find(Path::new(""), &request.project.lookup())? {
        found.apply_plugins(&mut plugins);
    }
    #[cfg(not(feature = "project"))]
    let _ = &request.project;
    let config = collect_config(request.inputs_json.as_deref(), &request.inputs)?;

    #[cfg(feature = "plugin-env")]
    let options = plugins.options().preparing_environments();
    #[cfg(not(feature = "plugin-env"))]
    let options = plugins.options();
    let extensions = Extensions::load(&options)?;
    let kind = resolve(&extensions, &request.plugin, &request.operation)?;
    let descriptor = extensions.registry.descriptors().into_iter().find(|d| d.kind == kind);
    let outputs: Vec<String> =
        descriptor.as_ref().map(|d| d.outputs.iter().map(|o| o.name.clone()).collect()).unwrap_or_default();
    // A branching operation leaves by a named handle: every handle reaches the end.
    let handles: Vec<String> = match descriptor.as_ref().map(|d| &d.handles) {
        Some(graphrt_core::catalog::Handles::Fixed { handles }) => handles.clone(),
        _ => Vec::new(),
    };
    let document = workflow(&kind, &config, &outputs, &handles);
    let text = serde_json::to_string(&document).map_err(|e| CliError::failed(e.to_string()))?;
    let parsed = Workflow::parse(&text).map_err(|e| CliError::invalid(format!("{kind}: {e}")))?;
    let graph = Graph::build(parsed, &extensions.registry)
        .map_err(|e| CliError::invalid(crate::extensions::explain_unknown_kind(format!("{kind}: {e}"))))?;
    let graph = std::sync::Arc::new(graph);

    let mut limits = graphrt_core::engine::Limits::default();
    limits.max_duration_ms = request.timeout_ms.or(limits.max_duration_ms);
    let tools = extensions.tools.clone();
    let service_options = setup::ServiceOptions { plugins: options, ..setup::ServiceOptions::default() };
    crate::block_on_current_thread(async move {
        let services = setup::services(&service_options, tools).await?;
        let mut input = RunInput::new();
        input.env = setup::workflow_env(&graph, &service_options);
        for (name, dir) in crate::run::run_dirs(Path::new("")) {
            input.sys.insert(name.to_owned(), Value::from(dir.to_string_lossy().into_owned()));
        }
        let engine =
            Engine::new(graph).with_services(services).with_clock(std::sync::Arc::new(TokioClock)).with_limits(limits);
        let mut stream = engine.run(input);
        // `extensions` owns the plugin processes: keep it until the run ends.
        let _keep = &extensions;
        let mut code = EXIT_FAILED;
        while let Some(event) = stream.next().await {
            if let Some(c) = finish(&event)? {
                code = c;
            }
        }
        Ok(code)
    })
}

/// Handle a terminal event: print the outputs or the reason, return the exit code.
fn finish(event: &Event) -> Result<Option<u8>, CliError> {
    match event {
        Event::RunSucceeded { outputs, .. } => {
            let object: serde_json::Map<String, serde_json::Value> =
                outputs.iter().map(|(k, v)| (k.clone(), v.to_json())).collect();
            let text = serde_json::to_string_pretty(&serde_json::Value::Object(object))
                .map_err(|e| CliError::failed(format!("encoding JSON: {e}")))?;
            writeln!(std::io::stdout().lock(), "{text}")
                .map_err(|e| CliError::failed(format!("writing output: {e}")))?;
            Ok(Some(EXIT_OK))
        }
        Event::RunFailed { error, .. } => {
            eprintln!("error: operation failed: {error}");
            Ok(Some(EXIT_FAILED))
        }
        Event::RunAborted { reason, .. } => {
            eprintln!("operation aborted: {reason}");
            Ok(Some(EXIT_ABORTED))
        }
        Event::RunPaused { .. } => {
            eprintln!(
                "error: the operation paused to wait for input, which `graphrt plugin run` cannot give; use a workflow"
            );
            Ok(Some(EXIT_PAUSED))
        }
        _ => Ok(None),
    }
}

/// `--inputs-json` first, then `--input` flags over it.
fn collect_config(inputs_json: Option<&str>, inputs: &[String]) -> Result<IndexMap<String, Value>, CliError> {
    let mut config = IndexMap::new();
    if let Some(source) = inputs_json {
        config.extend(setup::read_inputs_json(source)?);
    }
    for raw in inputs {
        let (key, value) = setup::parse_assignment(raw)?;
        config.insert(key, value);
    }
    if let Some(key) = config.keys().find(|k| RESERVED.contains(&k.as_str())) {
        return Err(CliError::usage(format!(
            "input `{key}` is a node field of the workflow format, not a setting of the operation"
        )));
    }
    Ok(config)
}

/// The node kind of `operation` in `plugin`, which must have loaded.
fn resolve(extensions: &Extensions, plugin: &str, operation: &str) -> Result<String, CliError> {
    let summary = extensions
        .plugins
        .iter()
        .find(|p| p.name == plugin)
        .ok_or_else(|| CliError::usage(format!("plugin `{plugin}` not found (see `graphrt plugin list`)")))?;
    if let Some(error) = &summary.error {
        return Err(CliError::failed(format!("plugin `{plugin}` failed to load: {error}")));
    }
    let prefix = format!("{plugin}.");
    let kind = if operation.starts_with(&prefix) { operation.to_owned() } else { format!("{prefix}{operation}") };
    if summary.nodes.contains(&kind) {
        return Ok(kind);
    }
    let known: Vec<&str> = summary.nodes.iter().map(|n| n.strip_prefix(&prefix).unwrap_or(n)).collect();
    let hint =
        if known.is_empty() { "it has no operations".to_owned() } else { format!("operations: {}", known.join(", ")) };
    Err(CliError::usage(format!("plugin `{plugin}` has no operation `{operation}` ({hint})")))
}

/// The workflow that runs `kind` once with `config`, ending with `outputs`.
fn workflow(kind: &str, config: &IndexMap<String, Value>, outputs: &[String], handles: &[String]) -> serde_json::Value {
    let mut node = serde_json::Map::new();
    node.insert("id".into(), NODE_ID.into());
    node.insert("type".into(), kind.into());
    for (key, value) in config {
        node.insert(key.clone(), value.to_json());
    }
    let end: Vec<serde_json::Value> =
        outputs.iter().map(|name| serde_json::json!({ "variable": name, "value_selector": [NODE_ID, name] })).collect();
    let mut edges = vec![serde_json::json!({ "source": "start", "target": NODE_ID })];
    if handles.is_empty() {
        edges.push(serde_json::json!({ "source": NODE_ID, "target": "end" }));
    }
    edges.extend(handles.iter().map(|h| serde_json::json!({ "source": NODE_ID, "target": "end", "handle": h })));
    serde_json::json!({
        "version": "1",
        "name": "plugin-run",
        "graph": {
            "nodes": [
                { "id": "start", "type": "start" },
                serde_json::Value::Object(node),
                { "id": "end", "type": "end", "outputs": end },
            ],
            "edges": edges,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_merges_json_then_flags() {
        let config =
            collect_config(Some(r#"{"a": 1, "b": "x"}"#), &["b=y".to_owned(), "c:=[1,2]".to_owned()]).expect("config");
        assert_eq!(config["a"].to_json(), serde_json::json!(1));
        assert_eq!(config["b"].to_json(), serde_json::json!("y"));
        assert_eq!(config["c"].to_json(), serde_json::json!([1, 2]));
    }

    #[test]
    fn reserved_node_fields_are_refused() {
        let error = collect_config(None, &["type=x".to_owned()]).expect_err("reserved");
        assert_eq!(error.code, crate::error::EXIT_INVALID);
        assert!(error.message.contains("`type`"), "{}", error.message);
    }

    #[test]
    fn workflow_has_one_node_and_the_operations_outputs() {
        let mut config = IndexMap::new();
        config.insert("limit".to_owned(), Value::from_json(serde_json::json!(5)));
        let doc = workflow("acme.lookup", &config, &["data".to_owned()], &[]);
        let nodes = &doc["graph"]["nodes"];
        assert_eq!(nodes[1]["type"], "acme.lookup");
        assert_eq!(nodes[1]["limit"], 5);
        assert_eq!(nodes[2]["outputs"][0]["value_selector"], serde_json::json!([NODE_ID, "data"]));
    }
}
