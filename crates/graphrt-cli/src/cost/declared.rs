//! The model calls a workflow will make, read from its document, for an estimate with no
//! recording. Only what the document says is known: the literal text of the prompts (variables
//! are not expanded, so their size is not counted), the output limit and how often an agent may
//! call its model. A recording of an earlier run gives a far better figure.

use graphrt_core::Workflow;
use serde_json::{Value, json};

/// Node kinds that call a model.
const MODEL_KINDS: [&str; 4] = ["llm", "question-classifier", "parameter-extractor", "agent"];
/// What an `agent` node does when `max_iterations` is not set.
const DEFAULT_AGENT_ITERATIONS: u64 = 10;

/// What the estimate needs to know about a node's model calls.
#[derive(Debug, Clone, PartialEq)]
pub struct DeclaredCall {
    pub node: String,
    pub model: String,
    pub prompt_chars: u64,
    pub max_output_tokens: Option<u64>,
    pub count: u64,
}

impl DeclaredCall {
    /// The call as the router's `POST /v1/estimate` takes it.
    pub fn to_json(&self) -> Value {
        let mut call = json!({
            "node": self.node,
            "model": self.model,
            "prompt_chars": self.prompt_chars,
            "count": self.count,
        });
        if let (Some(max), Some(map)) = (self.max_output_tokens, call.as_object_mut()) {
            map.insert("max_output_tokens".into(), json!(max));
        }
        call
    }
}

/// The model calls of a workflow. `model` replaces the model of every node, as `--model` does
/// for a run. Nodes without a model name are left out and returned by name in the second part.
pub fn declared_calls(workflow: &Workflow, model: Option<&str>) -> (Vec<DeclaredCall>, Vec<String>) {
    let mut calls = Vec::new();
    let mut skipped = Vec::new();
    for node in workflow.graph.nodes.iter().filter(|n| MODEL_KINDS.contains(&n.kind.as_str())) {
        let spec = node.config.get("model");
        let name = model.map(bare).or_else(|| spec.and_then(|m| m.get("name")).and_then(Value::as_str).map(bare));
        let Some(name) = name.filter(|n| !n.trim().is_empty() && !n.contains("{{")) else {
            skipped.push(node.id.clone());
            continue;
        };
        let max_output_tokens = spec
            .and_then(|m| m.pointer("/completion_params/max_tokens"))
            .or_else(|| spec.and_then(|m| m.pointer("/completion_params/max_completion_tokens")))
            .and_then(Value::as_u64);
        let count = if node.kind == "agent" {
            node.config.get("max_iterations").and_then(Value::as_u64).unwrap_or(DEFAULT_AGENT_ITERATIONS).max(1)
        } else {
            1
        };
        let config_without_model: u64 =
            node.config.iter().filter(|(key, _)| key.as_str() != "model").map(|(_, value)| text_chars(value)).sum();
        calls.push(DeclaredCall {
            node: node.id.clone(),
            model: name.to_owned(),
            prompt_chars: config_without_model,
            max_output_tokens,
            count,
        });
    }
    (calls, skipped)
}

/// `provider/name` as `name`: the router prices models by their name.
pub fn bare(model: &str) -> &str {
    model.rsplit_once('/').map_or(model, |(_, name)| name)
}

/// Characters of every string in a value.
fn text_chars(value: &Value) -> u64 {
    match value {
        Value::String(s) => u64::try_from(s.chars().count()).unwrap_or(u64::MAX),
        Value::Array(items) => items.iter().map(text_chars).fold(0, u64::saturating_add),
        Value::Object(map) => map.values().map(text_chars).fold(0, u64::saturating_add),
        _ => 0,
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn workflow() -> Workflow {
        Workflow::parse(
            r#"version: "1"
name: support
graph:
  nodes:
    - { id: start, type: start, variables: [ { variable: q, type: paragraph, required: true } ] }
    - id: extract
      type: llm
      model: { provider: openai, name: gpt-4o-mini, completion_params: { max_tokens: 200 } }
      prompt_template:
        - { role: system, text: "Extract the order id." }
        - { role: user, text: "{{#start.q#}}" }
    - id: agent
      type: agent
      model: { provider: anthropic, name: claude-sonnet-5-5 }
      instruction: "You are an order desk assistant."
      query: "{{#start.q#}}"
      max_iterations: 4
    - { id: answer, type: answer, answer: "{{#agent.text#}}" }
  edges:
    - { source: start, target: extract }
    - { source: extract, target: agent }
    - { source: agent, target: answer }
"#,
        )
        .expect("workflow parses")
    }

    #[test]
    fn model_nodes_become_calls_with_their_limits() {
        let (calls, skipped) = declared_calls(&workflow(), None);
        assert!(skipped.is_empty());
        assert_eq!(calls.len(), 2);
        let extract = &calls[0];
        assert_eq!((extract.node.as_str(), extract.model.as_str()), ("extract", "gpt-4o-mini"));
        assert_eq!((extract.max_output_tokens, extract.count), (Some(200), 1));
        assert!(extract.prompt_chars >= "Extract the order id.".chars().count() as u64);
        let agent = &calls[1];
        assert_eq!((agent.model.as_str(), agent.max_output_tokens, agent.count), ("claude-sonnet-5-5", None, 4));
    }

    #[test]
    fn a_model_override_replaces_every_model_and_drops_the_provider() {
        let (calls, _) = declared_calls(&workflow(), Some("openai/gpt-4o-mini"));
        assert!(calls.iter().all(|c| c.model == "gpt-4o-mini"));
    }

    #[test]
    fn a_node_whose_model_is_a_variable_is_reported_not_priced() {
        let mut w = workflow();
        for node in &mut w.graph.nodes {
            if node.id == "extract" {
                node.config.insert("model".into(), json!({"provider": "openai", "name": "{{#start.m#}}"}));
            }
        }
        let (calls, skipped) = declared_calls(&w, None);
        assert_eq!(skipped, ["extract"]);
        assert_eq!(calls.len(), 1);
    }

    #[test]
    fn the_call_is_the_routers_request_shape() {
        let call =
            DeclaredCall { node: "n".into(), model: "m".into(), prompt_chars: 10, max_output_tokens: None, count: 2 };
        assert_eq!(call.to_json(), json!({"node": "n", "model": "m", "prompt_chars": 10, "count": 2}));
    }
}
