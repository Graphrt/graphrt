//! `graphrt savings --apply`: the switches of the advice written into the workflow file.
//!
//! The file is edited as text, one scalar at a time, so that everything the switch does not touch
//! (comments, order, quotes, other nodes) stays byte for byte. Each edit is proved by parsing the
//! result: the workflow must be the one before with only that node's model changed. An edit that
//! cannot be proved that way (the model name is written in an unusual way, or the same text could be
//! more than one thing) is refused with what to change by hand, and nothing is written.

use graphrt_core::Workflow;
use serde_json::Value;

/// Node kinds that call a model.
const MODEL_KINDS: [&str; 4] = ["llm", "question-classifier", "parameter-extractor", "agent"];

/// One node moved to another model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switch {
    pub node: String,
    pub provider: String,
    pub model: String,
}

/// The switches of a router advice (`nodes[].action == "switch"` with `apply.node_model`), each
/// reached through `provider`.
pub fn switches_of(advice: &Value, provider: &str) -> Vec<Switch> {
    advice
        .get("nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|node| node.get("action").and_then(Value::as_str) == Some("switch"))
        .filter_map(|node| {
            let id = node.get("node").and_then(Value::as_str)?;
            let model = node.pointer("/apply/node_model").and_then(Value::as_str)?;
            Some(Switch { node: id.to_owned(), provider: provider.to_owned(), model: model.to_owned() })
        })
        .collect()
}

/// `text` (a workflow document) with every switch applied.
///
/// @throws String - a node that does not exist or calls no model, a model that is a variable or
/// not written in the node, or an edit that cannot be proved; the text to change by hand is named.
pub fn apply(text: &str, switches: &[Switch]) -> Result<String, String> {
    let mut current = text.to_owned();
    for switch in switches {
        current = apply_one(&current, switch)?;
    }
    Ok(current)
}

fn apply_one(text: &str, switch: &Switch) -> Result<String, String> {
    let before = Workflow::parse(text).map_err(|e| format!("the workflow does not read: {e}"))?;
    let node = before
        .graph
        .nodes
        .iter()
        .find(|n| n.id == switch.node)
        .ok_or_else(|| format!("the workflow has no node `{}`", switch.node))?;
    if !MODEL_KINDS.contains(&node.kind.as_str()) {
        return Err(format!("node `{}` is a `{}`, which calls no model", switch.node, node.kind));
    }
    let model = node.config.get("model").and_then(Value::as_object);
    let field = |key: &str| model.and_then(|m| m.get(key)).and_then(Value::as_str).map(str::to_owned);
    let hand = || {
        format!(
            "set `model: {{ provider: {}, name: {} }}` in node `{}` by hand",
            switch.provider, switch.model, switch.node
        )
    };
    let (Some(name), Some(provider)) = (field("name"), field("provider")) else {
        return Err(format!("node `{}` does not name its model's provider and name: {}", switch.node, hand()));
    };
    if name.contains("{{") || provider.contains("{{") {
        return Err(format!("the model of node `{}` is a variable: {}", switch.node, hand()));
    }
    let mut text = text.to_owned();
    if name != switch.model {
        text = replace_proved(&text, &switch.node, "name", &name, &switch.model).ok_or_else(hand)?;
    }
    if provider != switch.provider {
        text = replace_proved(&text, &switch.node, "provider", &provider, &switch.provider).ok_or_else(hand)?;
    }
    Ok(text)
}

/// `text` with the one occurrence of `old` replaced by `new` that changes `model.<key>` of `node`
/// and nothing else, proved by parsing. `None` when no occurrence, or more than one, does that.
fn replace_proved(text: &str, node: &str, key: &str, old: &str, new: &str) -> Option<String> {
    let expected = {
        let mut workflow = Workflow::parse(text).ok()?;
        let target = workflow.graph.nodes.iter_mut().find(|n| n.id == node)?;
        let model = target.config.get_mut("model")?.as_object_mut()?;
        model.insert(key.to_owned(), Value::String(new.to_owned()));
        serde_json::to_value(&workflow).ok()?
    };
    let mut proved = None;
    for (start, _) in text.match_indices(old) {
        let end = start + old.len();
        if !is_scalar_boundary(text, start, end) {
            continue;
        }
        let candidate = format!("{}{}{}", text.get(..start)?, new, text.get(end..)?);
        let Ok(parsed) = Workflow::parse(&candidate) else { continue };
        if serde_json::to_value(&parsed).ok().as_ref() == Some(&expected) {
            if proved.is_some() {
                // Two places give the same document: which one is meant cannot be told.
                return None;
            }
            proved = Some(candidate);
        }
    }
    proved
}

/// Whether `text[start..end]` stands as a whole YAML scalar: not part of a longer word.
fn is_scalar_boundary(text: &str, start: usize, end: usize) -> bool {
    let before = text.get(..start).and_then(|s| s.chars().next_back());
    let after = text.get(end..).and_then(|s| s.chars().next());
    let outside = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')));
    outside(before) && outside(after)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    const DOC: &str = "\
version: '1'
# The support flow.
graph:
  nodes:
    - { id: start, type: start, variables: [{ variable: q, type: string }] }
    - id: extract
      type: llm
      model:
        provider: openai
        name: gpt-5.4   # the big one
        completion_params: { temperature: 0 }
      prompt_template: [{ role: user, text: 'Use gpt-5.4 for {{#start.q#}}' }]
    - id: write
      type: llm
      model: { provider: openai, name: \"gpt-5.4\" }
      prompt_template: [{ role: user, text: hi }]
    - { id: end, type: end, outputs: [] }
  edges:
    - { source: start, target: extract }
    - { source: extract, target: write }
    - { source: write, target: end }
";

    fn switch(node: &str, provider: &str, model: &str) -> Switch {
        Switch { node: node.into(), provider: provider.into(), model: model.into() }
    }

    #[test]
    fn only_the_name_of_the_node_changes_and_comments_and_the_prompt_stay() {
        let out = apply(DOC, &[switch("extract", "openai", "gpt-4o-mini")]).unwrap();
        assert!(out.contains("name: gpt-4o-mini   # the big one"), "{out}");
        assert!(out.contains("# The support flow."));
        assert!(out.contains("'Use gpt-5.4 for"), "the prompt text is not the model");
        assert!(out.contains("name: \"gpt-5.4\""), "the other node stays");
        // One line differs.
        assert_eq!(DOC.lines().zip(out.lines()).filter(|(a, b)| a != b).count(), 1);
    }

    #[test]
    fn a_flow_mapping_with_quotes_and_another_provider_are_edited_too() {
        let out = apply(DOC, &[switch("write", "graphrt", "gemini-2.5-flash")]).unwrap();
        assert!(out.contains("model: { provider: graphrt, name: \"gemini-2.5-flash\" }"), "{out}");
        assert!(out.contains("name: gpt-5.4   # the big one"));
    }

    #[test]
    fn what_cannot_be_proved_is_refused_with_what_to_do_by_hand() {
        let missing = apply(DOC, &[switch("nope", "openai", "m")]).unwrap_err();
        assert!(missing.contains("no node `nope`"), "{missing}");
        let not_a_model = apply(DOC, &[switch("end", "openai", "m")]).unwrap_err();
        assert!(not_a_model.contains("calls no model"), "{not_a_model}");
        let variable = DOC.replace("name: gpt-5.4   # the big one", "name: '{{#env.MODEL#}}'");
        let refused = apply(&variable, &[switch("extract", "openai", "m")]).unwrap_err();
        assert!(refused.contains("variable") && refused.contains("by hand"), "{refused}");
    }

    #[test]
    fn the_advice_gives_the_switches_and_never_a_keep() {
        let advice = json!({"nodes": [
            {"node": "extract", "action": "switch", "apply": {"node_model": "gpt-4o-mini"}},
            {"node": "write", "action": "keep"},
            {"node": "odd", "action": "switch"}
        ]});
        assert_eq!(switches_of(&advice, "openai"), [switch("extract", "openai", "gpt-4o-mini")]);
    }
}
