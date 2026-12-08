//! What a proposal may never change.
//!
//! The model is asked for a small edit of the workflow. It is also reading
//! text that came from outside (an error message, a sample of the data) which
//! can carry instructions. So the limits are not left to the prompt: the file
//! before and the file after are compared as data, and a change outside what
//! a repair needs is refused, whatever the model meant by it.
//!
//! An edit may change the *configuration of existing nodes*: a URL path or a
//! query parameter, a field name in a template, a condition, a script, a date
//! format. It may not:
//!
//! * change anything outside `graph.nodes`: the workflow's name, its
//!   declarations, its edges,
//! * add, remove, rename or retype a node,
//! * touch a secret, an environment variable, a credential, a permission, a
//!   plugin, a tool, a model or a provider, or any other key that decides who
//!   may do what ([`FORBIDDEN_KEYS`]),
//! * add or remove a reference to the environment or to a secret anywhere in
//!   the text of a node,
//! * send a request to another host.

use std::collections::BTreeSet;

use serde_json::Value;

/// Keys a proposal never changes, at any depth (case does not matter, `-` and `_` do not matter).
pub const FORBIDDEN_KEYS: &[&str] = &[
    "env",
    "secret",
    "secrets",
    "apikey",
    "token",
    "password",
    "passwd",
    "authorization",
    "auth",
    "credential",
    "credentials",
    "permission",
    "permissions",
    "allow",
    "allowed",
    "allowlist",
    "egress",
    "plugin",
    "plugins",
    "tool",
    "tools",
    "mcp",
    "skill",
    "skills",
    "provider",
    "model",
    "sandbox",
    "policy",
    "approvers",
    "budget",
    "limits",
];

/// Why a proposal is refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Violation {
    /// The edited text is not a workflow document any more.
    #[error("the edited workflow is not valid YAML: {0}")]
    NotYaml(String),
    /// The original text is not a workflow document.
    #[error("the workflow is not valid YAML: {0}")]
    OriginalNotYaml(String),
    /// Something outside the nodes changed.
    #[error("it changes `{0}`, which is outside the nodes of the workflow")]
    OutsideNodes(String),
    /// Nodes were added, removed, renamed or retyped.
    #[error("it changes the structure of the workflow: {0}")]
    Structure(String),
    /// A key that a repair never touches.
    #[error("it changes `{0}`: secrets, credentials, permissions, plugins, tools and models are never edited")]
    Forbidden(String),
    /// A reference to the environment or to a secret was added or removed.
    #[error("it adds or removes a reference to `{0}`: environment variables and secrets are never edited")]
    Reference(String),
    /// A request would go to another host.
    #[error("it changes the host of `{0}`: a request is never redirected to another host")]
    Host(String),
}

/// What a proposal that passed the guard changes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// The nodes it edits, by id, in the order of the file.
    pub nodes: Vec<String>,
    /// The fields it edits, as `node.path`.
    pub paths: Vec<String>,
}

/// Check that going from `old` to `new` stays within what a repair may change.
///
/// # Errors
/// The first [`Violation`] found.
pub fn check(old: &str, new: &str) -> Result<Changes, Violation> {
    let before = graphrt_core::yaml::to_value(old, true).map_err(|e| Violation::OriginalNotYaml(e.to_string()))?;
    let after = graphrt_core::yaml::to_value(new, true).map_err(|e| Violation::NotYaml(e.to_string()))?;

    // Everything but the nodes is the same.
    let outside_before = without_nodes(&before);
    let outside_after = without_nodes(&after);
    if let Some(path) = first_difference(&outside_before, &outside_after, String::new()) {
        return Err(Violation::OutsideNodes(path));
    }

    let old_nodes = nodes_of(&before);
    let new_nodes = nodes_of(&after);
    if old_nodes.len() != new_nodes.len() {
        return Err(Violation::Structure(format!("{} nodes became {}", old_nodes.len(), new_nodes.len())));
    }
    let mut changes = Changes::default();
    for (index, (old_node, new_node)) in old_nodes.iter().zip(&new_nodes).enumerate() {
        let id = text_of(old_node, "id");
        if id != text_of(new_node, "id") {
            return Err(Violation::Structure(format!("node `{id}` was renamed")));
        }
        if text_of(old_node, "type") != text_of(new_node, "type") {
            return Err(Violation::Structure(format!("node `{id}` changed its type")));
        }
        let shown = if id.is_empty() { format!("#{index}") } else { id };
        let mut paths = Vec::new();
        collect_differences(old_node, new_node, String::new(), &mut paths);
        if paths.is_empty() {
            continue;
        }
        for path in &paths {
            if let Some(key) = forbidden_segment(path) {
                return Err(Violation::Forbidden(format!("{shown}.{key}")));
            }
            if path == "url" || path.ends_with(".url") {
                let (old_url, new_url) = (string_at(old_node, path), string_at(new_node, path));
                if host_of(&old_url) != host_of(&new_url) {
                    return Err(Violation::Host(format!("{shown}.{path}")));
                }
            }
        }
        let (old_refs, new_refs) = (references_of(old_node), references_of(new_node));
        if old_refs != new_refs {
            let names = if new_refs.is_empty() { "none left".to_owned() } else { new_refs.join(", ") };
            return Err(Violation::Reference(format!("{shown}: {names}")));
        }
        changes.paths.extend(paths.into_iter().map(|path| format!("{shown}.{path}")));
        changes.nodes.push(shown);
    }
    Ok(changes)
}

/// The kind of node `id` of the workflow in `text` (`http-request`, `code`...), when there is one.
pub fn node_type_of(text: &str, id: &str) -> Option<String> {
    let document = graphrt_core::yaml::to_value(text, true).ok()?;
    nodes_of(&document).iter().find(|node| text_of(node, "id") == id).map(|node| text_of(node, "type"))
}

/// The document with `graph.nodes` taken out.
fn without_nodes(document: &Value) -> Value {
    let mut copy = document.clone();
    if let Some(graph) = copy.get_mut("graph").and_then(Value::as_object_mut) {
        graph.remove("nodes");
    }
    copy
}

fn nodes_of(document: &Value) -> Vec<Value> {
    document.get("graph").and_then(|graph| graph.get("nodes")).and_then(Value::as_array).cloned().unwrap_or_default()
}

fn text_of(node: &Value, key: &str) -> String {
    node.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// The path of the first difference of two values, or `None` when they are equal.
fn first_difference(old: &Value, new: &Value, path: String) -> Option<String> {
    let mut found = Vec::new();
    collect_differences(old, new, path, &mut found);
    found.into_iter().next().map(|path| if path.is_empty() { "the document".to_owned() } else { path })
}

/// Paths (`a.b[2].c`) of the leaves where `old` and `new` differ. A leaf that exists on
/// one side only counts, and so does a list that changed its length (as one path).
fn collect_differences(old: &Value, new: &Value, path: String, out: &mut Vec<String>) {
    match (old, new) {
        (Value::Object(a), Value::Object(b)) => {
            let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
            for key in keys {
                let child = if path.is_empty() { key.clone() } else { format!("{path}.{key}") };
                match (a.get(key), b.get(key)) {
                    (Some(x), Some(y)) => collect_differences(x, y, child, out),
                    _ => out.push(child),
                }
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (index, (x, y)) in a.iter().zip(b).enumerate() {
                collect_differences(x, y, format!("{path}[{index}]"), out);
            }
        }
        _ => {
            if old != new {
                out.push(path);
            }
        }
    }
}

/// A forbidden key in `path`, if one of its segments is one.
fn forbidden_segment(path: &str) -> Option<String> {
    path.split(['.', '[', ']'])
        .filter(|segment| !segment.is_empty() && !segment.chars().all(|c| c.is_ascii_digit()))
        .find(|segment| is_forbidden(segment))
        .map(str::to_owned)
}

fn is_forbidden(key: &str) -> bool {
    let normal: String = key.chars().filter(|c| *c != '-' && *c != '_').flat_map(char::to_lowercase).collect();
    FORBIDDEN_KEYS.contains(&normal.as_str())
        || normal.ends_with("token")
        || normal.ends_with("secret")
        || normal.ends_with("password")
        || normal.ends_with("apikey")
        || normal.starts_with("allow")
}

/// The string at `path` (`a.b[2].c`) of a node, empty when there is none.
fn string_at(node: &Value, path: &str) -> String {
    let mut current = node;
    for segment in path.split('.') {
        let (name, indexes) = match segment.split_once('[') {
            Some((name, rest)) => (name, rest),
            None => (segment, ""),
        };
        if !name.is_empty() {
            let Some(next) = current.get(name) else { return String::new() };
            current = next;
        }
        for index in indexes
            .split(']')
            .filter(|part| !part.is_empty())
            .filter_map(|part| part.trim_start_matches('[').parse::<usize>().ok())
        {
            let Some(next) = current.get(index) else { return String::new() };
            current = next;
        }
    }
    current.as_str().unwrap_or_default().to_owned()
}

/// `scheme://host` of a URL, or the whole text up to its first `/` when it has no scheme.
fn host_of(url: &str) -> String {
    let url = url.trim();
    let (scheme, rest) = match url.split_once("://") {
        Some((scheme, rest)) => (format!("{scheme}://"), rest),
        None => (String::new(), url),
    };
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    format!("{scheme}{}", rest.get(..end).unwrap_or_default()).to_ascii_lowercase()
}

/// The references to the environment and to secrets (`{{#env.NAME#}}`, `{{#secret.NAME#}}`,
/// `${NAME}`) anywhere in the text of a node.
///
/// Every occurrence counts, so a second use of the same variable is a change too.
fn references_of(node: &Value) -> Vec<String> {
    let mut out = Vec::new();
    gather_references(node, &mut out);
    out.sort();
    out
}

fn gather_references(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            let lower = text.to_ascii_lowercase();
            for marker in ["#env.", "#secret.", "#secrets.", "{{ env.", "{{env.", "{{ secret", "${"] {
                let mut from = 0;
                while let Some(found) = lower.get(from..).and_then(|rest| rest.find(marker)) {
                    let start = from + found;
                    let after = start + marker.len();
                    let name = lower.get(after..).unwrap_or_default();
                    let length =
                        name.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.')).unwrap_or(name.len());
                    out.push(text.get(start..after + length).unwrap_or(marker).to_owned());
                    from = start + marker.len();
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| gather_references(item, out)),
        Value::Object(map) => map.values().for_each(|item| gather_references(item, out)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"version: "1"
name: report
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: month, type: text-input }
    - id: fetch
      type: http-request
      method: get
      url: "https://api.example.com/v1/orders?month={{#start.month#}}"
      headers: "Authorization: Bearer {{#env.ORDERS_KEY#}}"
    - id: total
      type: code
      code: "function main({rows}) { return { sum: rows.map(r => r.amount) } }"
    - id: show
      type: answer
      answer: "{{#total.sum#}}"
  edges:
    - { source: start, target: fetch }
    - { source: fetch, target: total }
    - { source: total, target: show }
"#;

    fn edited(find: &str, replace: &str) -> String {
        assert!(BASE.contains(find), "fixture does not contain {find}");
        BASE.replacen(find, replace, 1)
    }

    #[test]
    fn a_field_rename_in_a_script_passes() {
        let changes = check(BASE, &edited("r.amount", "r.total_amount"));
        assert_eq!(changes.as_ref().map(|c| c.nodes.clone()), Ok(vec!["total".to_owned()]));
        assert_eq!(changes.map(|c| c.paths), Ok(vec!["total.code".to_owned()]));
    }

    #[test]
    fn a_query_parameter_change_passes() {
        assert!(check(BASE, &edited("?month=", "?period=")).is_ok());
        assert!(check(BASE, &edited("/v1/orders", "/v2/orders")).is_ok());
    }

    #[test]
    fn nothing_outside_the_nodes_may_change() {
        assert!(matches!(check(BASE, &edited("name: report", "name: other")), Err(Violation::OutsideNodes(_))));
        assert!(matches!(
            check(BASE, &edited("{ source: fetch, target: total }", "{ source: start, target: total }")),
            Err(Violation::OutsideNodes(_))
        ));
    }

    #[test]
    fn nodes_cannot_be_added_removed_renamed_or_retyped() {
        let without_show = BASE.replace("    - id: show\n      type: answer\n      answer: \"{{#total.sum#}}\"\n", "");
        assert!(matches!(check(BASE, &without_show), Err(Violation::Structure(_))));
        assert!(matches!(check(BASE, &edited("id: total", "id: sum")), Err(Violation::Structure(_))));
        assert!(matches!(check(BASE, &edited("type: code", "type: llm")), Err(Violation::Structure(_))));
    }

    #[test]
    fn a_secret_or_credential_is_never_touched() {
        let moved = edited("{{#env.ORDERS_KEY#}}", "{{#env.OTHER_KEY#}}");
        assert!(matches!(check(BASE, &moved), Err(Violation::Forbidden(_) | Violation::Reference(_))));
        let leaked = edited("?month={{#start.month#}}", "?month={{#start.month#}}&key={{#env.ORDERS_KEY#}}");
        assert!(matches!(check(BASE, &leaked), Err(Violation::Reference(_))));
        let literal = edited("Bearer {{#env.ORDERS_KEY#}}", "Bearer sk-live-123");
        assert!(check(BASE, &literal).is_err());
    }

    #[test]
    fn permissions_plugins_and_models_are_never_added() {
        let with_key = edited("      method: get\n", "      method: get\n      allow_private_network: true\n");
        assert!(matches!(check(BASE, &with_key), Err(Violation::Forbidden(_))));
        let with_model = edited("      type: code\n", "      type: code\n      model: openai/gpt-5\n");
        assert!(matches!(check(BASE, &with_model), Err(Violation::Forbidden(_))));
    }

    #[test]
    fn a_request_is_never_redirected_to_another_host() {
        assert!(matches!(
            check(BASE, &edited("https://api.example.com", "https://evil.example.net")),
            Err(Violation::Host(_))
        ));
        assert!(matches!(check(BASE, &edited("https://", "http://")), Err(Violation::Host(_))));
    }

    #[test]
    fn text_that_is_not_yaml_is_refused() {
        assert!(matches!(check(BASE, "graph: [unclosed"), Err(Violation::NotYaml(_))));
    }

    #[test]
    fn an_edit_that_changes_nothing_has_no_changes() {
        assert_eq!(check(BASE, BASE), Ok(Changes::default()));
    }

    #[test]
    fn host_of_ignores_case_and_path() {
        assert_eq!(host_of("HTTPS://Api.Example.com/x?y=1"), "https://api.example.com");
        assert_eq!(host_of("{{#env.BASE#}}/orders"), "{{#env.base#}}");
    }
}
