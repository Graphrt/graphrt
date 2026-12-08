//! Read a recording: what each node did (model, tokens, time), and how two
//! recordings of the same workflow differ, node by node.
//!
//! This is what `graphrt recording show` and `graphrt recording diff` print.
//! Both work on the file alone, with no model, no plugin and no network.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use crate::format::{Entry, Kind, Recording};
use crate::rules::Rules;

/// How many differing fields of one call are listed.
const CHANGE_LINES: usize = 4;
/// The longest part of a value that is quoted.
const QUOTE_CHARS: usize = 120;

/// What a recording holds, in total and node by node, in the order the nodes first appear.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Overview {
    /// The `created_by` of the header.
    pub created_by: Option<String>,
    /// Calls in the file.
    pub calls: usize,
    /// Time of the calls made for real, `None` when the recording has no timings.
    pub ms: Option<u64>,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cost_micros: u64,
    pub nodes: Vec<NodeOverview>,
}

/// The calls one node made. `node` is `None` for calls that belong to no node.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct NodeOverview {
    pub node: Option<String>,
    /// Calls by kind (`model`, `tool`, `tools`, `node`, `embedding`).
    pub calls: BTreeMap<String, usize>,
    /// `provider/model` of its model calls, in order of first use.
    pub models: Vec<String>,
    /// What else it called, as `tool orders/search_orders`, in order of first use.
    pub targets: Vec<String>,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cost_micros: u64,
    /// Time of its calls made for real, `None` when the recording has no timings.
    pub ms: Option<u64>,
}

/// Summarize `recording`.
pub fn overview(recording: &Recording) -> Overview {
    let mut nodes: Vec<NodeOverview> = Vec::new();
    for entry in &recording.entries {
        let index = match nodes.iter().position(|n| n.node == entry.node) {
            Some(index) => index,
            None => {
                nodes.push(NodeOverview { node: entry.node.clone(), ..NodeOverview::default() });
                nodes.len() - 1
            }
        };
        if let Some(node) = nodes.get_mut(index) {
            add_entry(node, entry);
        }
    }
    let ms = nodes.iter().filter_map(|n| n.ms).fold(None, |sum, ms| Some(sum.unwrap_or(0) + ms));
    Overview {
        created_by: recording.header.created_by.clone(),
        calls: recording.entries.len(),
        ms,
        prompt_tokens: nodes.iter().map(|n| n.prompt_tokens).sum(),
        completion_tokens: nodes.iter().map(|n| n.completion_tokens).sum(),
        cost_micros: nodes.iter().map(|n| n.cost_micros).sum(),
        nodes,
    }
}

fn add_entry(node: &mut NodeOverview, entry: &Entry) {
    *node.calls.entry(entry.kind.as_str().to_owned()).or_insert(0) += 1;
    match entry.kind {
        Kind::Model => {
            let model = entry.input.get("model").and_then(Value::as_str).unwrap_or("?");
            push_once(&mut node.models, format!("{}/{model}", entry.target));
        }
        kind => push_once(&mut node.targets, format!("{} {}", kind.as_str(), entry.target)),
    }
    let (prompt, completion, cost) = usage_of(entry);
    node.prompt_tokens += prompt;
    node.completion_tokens += completion;
    node.cost_micros += cost;
    if let Some(ms) = entry.ms {
        node.ms = Some(node.ms.unwrap_or(0) + ms);
    }
}

fn push_once(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// Prompt tokens, completion tokens and cost of one call. A model call reports them in its
/// last `usage` delta, a node in its `usage`, an embedding in its `tokens`.
fn usage_of(entry: &Entry) -> (u64, u64, u64) {
    let Some(output) = &entry.output else { return (0, 0, 0) };
    let field = |usage: &Value, name: &str| usage.get(name).and_then(Value::as_u64).unwrap_or(0);
    let from_usage =
        |usage: &Value| (field(usage, "prompt_tokens"), field(usage, "completion_tokens"), field(usage, "cost_micros"));
    match entry.kind {
        Kind::Model => output
            .get("deltas")
            .and_then(Value::as_array)
            .and_then(|deltas| deltas.iter().rev().find_map(|delta| delta.get("usage")))
            .map_or((0, 0, 0), from_usage),
        Kind::Node => output.get("usage").map_or((0, 0, 0), from_usage),
        Kind::Embedding => (output.get("tokens").and_then(Value::as_u64).unwrap_or(0), 0, 0),
        Kind::Tool => (0, 0, output.get("cost_micros").and_then(Value::as_u64).unwrap_or(0)),
        Kind::Tools => (0, 0, 0),
    }
}

/// How two recordings differ, node by node.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Comparison {
    /// No node differs in what it called, which model, what it sent or what came back.
    /// Tokens and time may differ.
    pub identical: bool,
    /// Nodes of both recordings, in the order of the first, then those only the second has.
    pub nodes: Vec<NodeComparison>,
}

/// One node in both recordings. A side is `None` when its recording has no call of the node.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NodeComparison {
    pub node: Option<String>,
    pub a: Option<NodeOverview>,
    pub b: Option<NodeOverview>,
    /// The calls, matched by position within the node, that differ.
    pub changes: Vec<CallChange>,
    /// The two sides do not differ in what they call, the model, what is sent or what comes back.
    pub same: bool,
}

/// A call (the n-th of its node) that differs between the recordings.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CallChange {
    /// Position among the calls of the node, from 1.
    pub call: usize,
    pub kind: String,
    /// `target` of both sides when it differs (another provider, another tool).
    pub target: Option<(String, String)>,
    /// Fields of the input that differ, as `path: A <value>, B <value>`.
    pub input: Vec<String>,
    /// What came back, when it differs: the text of a model or a tool, the outputs of a node.
    pub answer: Option<(String, String)>,
}

/// Compare two recordings of (versions of) a workflow.
pub fn compare(a: &Recording, b: &Recording) -> Comparison {
    let rules = Rules::new(&[], &[]);
    let (left, right) = (overview(a), overview(b));
    let mut order: Vec<Option<String>> = left.nodes.iter().map(|n| n.node.clone()).collect();
    for node in &right.nodes {
        if !order.contains(&node.node) {
            order.push(node.node.clone());
        }
    }
    let mut nodes = Vec::with_capacity(order.len());
    for node in order {
        let side = |overview: &Overview| overview.nodes.iter().find(|n| n.node == node).cloned();
        let (oa, ob) = (side(&left), side(&right));
        let calls_of = |recording: &Recording| -> Vec<Entry> {
            recording.entries.iter().filter(|entry| entry.node == node).cloned().collect()
        };
        let (ca, cb) = (calls_of(a), calls_of(b));
        let mut changes = Vec::new();
        for (index, (x, y)) in ca.iter().zip(&cb).enumerate() {
            if let Some(change) = change_between(&rules, index + 1, x, y) {
                changes.push(change);
            }
        }
        let same = match (&oa, &ob) {
            (Some(x), Some(y)) => {
                x.calls == y.calls && x.models == y.models && x.targets == y.targets && changes.is_empty()
            }
            _ => false,
        };
        nodes.push(NodeComparison { node, a: oa, b: ob, changes, same });
    }
    Comparison { identical: nodes.iter().all(|n| n.same), nodes }
}

fn change_between(rules: &Rules, call: usize, a: &Entry, b: &Entry) -> Option<CallChange> {
    let target = (a.target != b.target).then(|| (a.target.clone(), b.target.clone()));
    let mut input = Vec::new();
    changes_at(&rules.canonical(&a.input), &rules.canonical(&b.input), &mut Vec::new(), &mut input);
    let (text_a, text_b) = (answer_of(a), answer_of(b));
    let answer = (text_a != text_b).then_some((text_a, text_b));
    if target.is_none() && input.is_empty() && answer.is_none() {
        return None;
    }
    let total = input.len();
    input.truncate(CHANGE_LINES);
    if total > CHANGE_LINES {
        input.push(format!("... and {} more", total - CHANGE_LINES));
    }
    Some(CallChange { call, kind: a.kind.as_str().to_owned(), target, input, answer })
}

/// What came back, as text one can compare.
fn answer_of(entry: &Entry) -> String {
    if let Some(error) = &entry.error {
        return format!("error: {}", error.get("message").and_then(Value::as_str).unwrap_or("(no message)"));
    }
    let Some(output) = &entry.output else { return String::new() };
    match entry.kind {
        Kind::Model => output
            .get("deltas")
            .and_then(Value::as_array)
            .map(|deltas| {
                deltas.iter().filter_map(|delta| delta.get("text").and_then(Value::as_str)).collect::<String>()
            })
            .unwrap_or_default(),
        Kind::Tool => output.get("text").and_then(Value::as_str).unwrap_or_default().to_owned(),
        Kind::Node => output.get("outputs").map(Value::to_string).unwrap_or_default(),
        Kind::Embedding => output
            .get("vectors")
            .map(|v| format!("{} vector(s)", v.as_array().map_or(0, Vec::len)) + &digest(v))
            .unwrap_or_default(),
        Kind::Tools => output.get("tools").map(Value::to_string).unwrap_or_default(),
    }
}

/// A short stand-in for a large value that is compared, not read.
fn digest(value: &Value) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(value.to_string().as_bytes());
    let hex: String = hash.iter().take(6).map(|byte| format!("{byte:02x}")).collect();
    format!(" #{hex}")
}

fn quote(value: &Value) -> String {
    let text = value.to_string();
    if text.chars().count() <= QUOTE_CHARS {
        return text;
    }
    let mut cut: String = text.chars().take(QUOTE_CHARS).collect();
    cut.push_str("...");
    cut
}

fn changes_at(a: &Value, b: &Value, path: &mut Vec<String>, lines: &mut Vec<String>) {
    if a == b {
        return;
    }
    let here = || if path.is_empty() { "(input)".to_owned() } else { path.join(".") };
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (key, left) in x {
                path.push(key.clone());
                match y.get(key) {
                    Some(right) => changes_at(left, right, path, lines),
                    None => lines.push(format!("{}: A {}, B has none", path.join("."), quote(left))),
                }
                path.pop();
            }
            for (key, right) in y.iter().filter(|(key, _)| !x.contains_key(*key)) {
                path.push(key.clone());
                lines.push(format!("{}: A has none, B {}", path.join("."), quote(right)));
                path.pop();
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            for index in 0..x.len().max(y.len()) {
                path.push(index.to_string());
                match (x.get(index), y.get(index)) {
                    (Some(left), Some(right)) => changes_at(left, right, path, lines),
                    (Some(left), None) => lines.push(format!("{}: A {}, B has none", path.join("."), quote(left))),
                    (None, Some(right)) => lines.push(format!("{}: A has none, B {}", path.join("."), quote(right))),
                    (None, None) => {}
                }
                path.pop();
            }
        }
        _ => lines.push(format!("{}: A {}, B {}", here(), quote(a), quote(b))),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use serde_json::json;

    use super::*;
    use crate::format::Header;

    fn model(node: &str, model: &str, text: &str, prompt: u64, ms: Option<u64>) -> Entry {
        Entry {
            seq: 0,
            kind: Kind::Model,
            node: Some(node.into()),
            target: "openai".into(),
            input: json!({"model": model, "messages": [{"role": "user", "content": "hi"}]}),
            output: Some(json!({"deltas": [
                {"text": text},
                {"usage": {"prompt_tokens": prompt, "completion_tokens": 5, "total_tokens": prompt + 5}},
                {"usage": {"prompt_tokens": prompt, "completion_tokens": 7, "total_tokens": prompt + 7}},
                {"finish": "stop"}
            ]})),
            error: None,
            ms,
        }
    }

    fn recording(entries: Vec<Entry>) -> Recording {
        Recording { header: Header::new(Some("graphrt test".into())), entries }
    }

    #[test]
    fn a_node_is_summed_up_by_model_tokens_and_time() {
        let recording = recording(vec![
            model("agent", "gpt-4o-mini", "a", 10, Some(100)),
            model("agent", "gpt-4o-mini", "b", 20, Some(50)),
            model("other", "gpt-5", "c", 1, None),
        ]);
        let overview = overview(&recording);
        assert_eq!(overview.calls, 3);
        assert_eq!(overview.nodes.len(), 2);
        let agent = &overview.nodes[0];
        assert_eq!(agent.models, ["openai/gpt-4o-mini"]);
        assert_eq!((agent.prompt_tokens, agent.completion_tokens), (30, 14), "the last usage delta of a call counts");
        assert_eq!(agent.ms, Some(150));
        assert_eq!(overview.nodes[1].ms, None, "a call without a timing says so");
        assert_eq!(overview.ms, Some(150));
    }

    #[test]
    fn two_recordings_differ_by_model_answer_and_node() {
        let a =
            recording(vec![model("agent", "gpt-4o-mini", "shipped", 10, Some(1)), model("gone", "m", "x", 1, None)]);
        let b =
            recording(vec![model("agent", "gpt-5-mini", "on its way", 12, Some(2)), model("new", "m", "x", 1, None)]);
        let comparison = compare(&a, &b);
        assert!(!comparison.identical);
        let agent = &comparison.nodes[0];
        assert!(!agent.same);
        let change = &agent.changes[0];
        assert_eq!(change.call, 1);
        assert_eq!(change.input, ["model: A \"gpt-4o-mini\", B \"gpt-5-mini\""]);
        assert_eq!(change.answer, Some(("shipped".into(), "on its way".into())));
        assert!(comparison.nodes[1].b.is_none(), "a node only the first has");
        assert!(comparison.nodes[2].a.is_none(), "a node only the second has");
    }

    #[test]
    fn recordings_that_differ_only_in_time_and_ids_are_identical() {
        let mut x = model("agent", "m", "same", 10, Some(5));
        let mut y = model("agent", "m", "same", 10, Some(900));
        x.input = json!({"model": "m", "messages": [{"content": "at 2026-01-01T00:00:01Z id 00000000-0000-4000-8000-000000000001"}]});
        y.input = json!({"model": "m", "messages": [{"content": "at 2026-02-02T00:00:09Z id 00000000-0000-4000-8000-000000000002"}]});
        assert!(compare(&recording(vec![x]), &recording(vec![y])).identical);
    }
}
