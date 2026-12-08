//! The provenance of a run: the facts its `fact-set` nodes collected, who cited them, and the
//! figures nobody could source, as one JSON document (`graphrt run --provenance-out`) and as
//! text for a reader (`graphrt trace`).
//!
//! A [`Recorder`] watches the events of a run. A node of kind `fact-set` contributes its `facts`,
//! and any node with a `cited` output (an `llm` node with `grounding.cite`) contributes a
//! narrative: the facts it cited and the figures it could not source (`unsupported`). A workflow
//! without such nodes gives an empty trace and costs nothing.
//!
//! ```json
//! { "version": 1, "run_id": "...",
//!   "facts": [{ "id", "label"?, "value", "unit"?, "source": { "node", "kind"?, "query"?, "file"?,
//!               "row"?, "column"?, "at" }, "node_id", "cited_by": ["write"] }],
//!   "narratives": [{ "node_id", "grounded", "cited": [], "unsupported": [], "sources" }],
//!   "summary": { "facts", "narratives", "problems" } }
//! ```

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use serde_json::{Value as Json, json};

use crate::event::Event;
use crate::nodes::fact_set::describe;

/// Version of the trace document.
pub const VERSION: u32 = 1;

/// Collects the provenance of a run from its events.
#[derive(Debug, Default)]
pub struct Recorder {
    run_id: Option<String>,
    kinds: HashMap<Arc<str>, Arc<str>>,
    facts: Vec<Json>,
    narratives: Vec<Json>,
}

impl Recorder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads one event of the run.
    pub fn observe(&mut self, event: &Event) {
        match event {
            Event::RunStarted { run_id, .. } => self.run_id = Some(run_id.clone()),
            Event::NodeStarted { node_id, kind, .. } => {
                self.kinds.insert(node_id.clone(), kind.clone());
            }
            Event::NodeSucceeded { node_id, outputs, .. } => {
                let kind = self.kinds.get(node_id).map(|kind| kind.to_string()).unwrap_or_default();
                if kind == "fact-set" {
                    if let Some(Json::Array(facts)) = outputs.get("facts").map(crate::value::Value::to_json) {
                        for mut fact in facts {
                            if let Some(fact) = fact.as_object_mut() {
                                fact.insert("node_id".into(), json!(node_id.to_string()));
                            }
                            self.facts.push(fact);
                        }
                    }
                } else if let Some(cited) = outputs.get("cited") {
                    self.narratives.push(json!({
                        "node_id": node_id.to_string(),
                        "grounded": outputs.get("grounded").map(crate::value::Value::to_json).unwrap_or(Json::Null),
                        "cited": cited.to_json(),
                        "unsupported": outputs.get("unsupported").map(crate::value::Value::to_json).unwrap_or_else(|| json!([])),
                        "sources": outputs.get("sources").map(crate::value::Value::to_json).unwrap_or(Json::Null),
                    }));
                }
            }
            _ => {}
        }
    }

    /// Whether the run held any fact or narrative.
    pub fn is_empty(&self) -> bool {
        self.facts.is_empty() && self.narratives.is_empty()
    }

    /// The trace document.
    pub fn finish(&self) -> Json {
        let facts: Vec<Json> = self
            .facts
            .iter()
            .map(|fact| {
                let mut fact = fact.clone();
                let id = fact.get("id").and_then(Json::as_str).unwrap_or_default().to_owned();
                let citing: Vec<Json> = self
                    .narratives
                    .iter()
                    .filter(|narrative| {
                        narrative["cited"].as_array().is_some_and(|ids| ids.iter().any(|cited| cited == &json!(id)))
                    })
                    .map(|narrative| narrative["node_id"].clone())
                    .collect();
                if let Some(object) = fact.as_object_mut() {
                    let kind = object
                        .get("source")
                        .and_then(|source| source.get("node"))
                        .and_then(Json::as_str)
                        .and_then(|node| self.kinds.get(node))
                        .map(|kind| json!(kind.to_string()));
                    if let (Some(kind), Some(source)) = (kind, object.get_mut("source").and_then(Json::as_object_mut)) {
                        source.insert("kind".into(), kind);
                    }
                    object.insert("cited_by".into(), Json::Array(citing));
                }
                fact
            })
            .collect();
        let problems: usize =
            self.narratives.iter().map(|narrative| narrative["unsupported"].as_array().map_or(0, Vec::len)).sum();
        json!({
            "version": VERSION,
            "run_id": self.run_id,
            "facts": facts,
            "narratives": self.narratives,
            "summary": { "facts": self.facts.len(), "narratives": self.narratives.len(), "problems": problems },
        })
    }
}

/// The whole trace for a reader: each fact with its source, and what each narrative could not
/// source.
pub fn render_report(trace: &Json) -> String {
    let mut out = String::new();
    let facts = trace["facts"].as_array().map(Vec::as_slice).unwrap_or_default();
    let _ = writeln!(out, "Facts ({}):", facts.len());
    for fact in facts {
        let _ = writeln!(out, "  {}", describe(fact));
    }
    for narrative in trace["narratives"].as_array().map(Vec::as_slice).unwrap_or_default() {
        let _ = writeln!(out, "\n{}", narrative_line(narrative));
        for item in narrative["unsupported"].as_array().map(Vec::as_slice).unwrap_or_default() {
            let _ = writeln!(out, "  - {}", problem_line(item));
        }
    }
    out
}

/// One fact and where its figure is used, or `None` when the trace has no fact `id`.
pub fn render_fact(trace: &Json, id: &str) -> Option<String> {
    let fact = trace["facts"].as_array()?.iter().find(|fact| fact["id"] == json!(id))?;
    let mut out = describe(fact);
    out.push('\n');
    let node_id = fact["node_id"].as_str().unwrap_or_default();
    let _ = writeln!(out, "  collected by node `{node_id}`");
    match fact["cited_by"].as_array().map(Vec::as_slice).unwrap_or_default() {
        [] => out.push_str("  not cited by any narrative\n"),
        citing => {
            let names: Vec<&str> = citing.iter().filter_map(Json::as_str).collect();
            let _ = writeln!(out, "  cited by {}", names.join(", "));
        }
    }
    Some(out)
}

/// The facts whose value reads as `figure` (`1,234,567`, `13.2%`): where a number of the report
/// came from, for `graphrt trace --number`.
pub fn facts_of_figure<'a>(trace: &'a Json, figure: &str) -> Vec<&'a Json> {
    use crate::grounding::figures::{Figures, NumberRules};
    let rules = NumberRules { ratios_as_percent: true, ..NumberRules::default() };
    trace["facts"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|fact| {
            let mut figures = Figures::new();
            figures.add_json(&fact["value"]);
            figures.unsupported(figure, rules).is_empty() && !Figures::new().unsupported(figure, rules).is_empty()
        })
        .collect()
}

fn narrative_line(narrative: &Json) -> String {
    let cited: Vec<&str> =
        narrative["cited"].as_array().map(Vec::as_slice).unwrap_or_default().iter().filter_map(Json::as_str).collect();
    let node = narrative["node_id"].as_str().unwrap_or_default();
    let problems = narrative["unsupported"].as_array().map_or(0, Vec::len);
    let state = if problems == 0 {
        "every figure sourced".to_owned()
    } else {
        format!("{problems} figure(s) without a source")
    };
    format!(
        "Narrative `{node}`: cites {} ({state})",
        if cited.is_empty() { "nothing".to_owned() } else { cited.join(", ") }
    )
}

fn problem_line(item: &Json) -> String {
    let get = |key: &str| item.get(key).and_then(Json::as_str).unwrap_or_default();
    let message = if get("message").is_empty() { get("reason") } else { get("message") };
    let mut line = String::new();
    let _ = write!(line, "[{}] {message}", get("reason"));
    if !get("sentence").is_empty() {
        let _ = write!(line, ": \"{}\"", get("sentence"));
    }
    line
}

/// The ids of the facts of a trace.
pub fn fact_ids(trace: &Json) -> Vec<String> {
    trace["facts"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|fact| fact["id"].as_str().map(str::to_owned))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Event;
    use crate::value::Value;
    use crate::variables::Variables;

    fn started(node: &str, kind: &str) -> Event {
        Event::NodeStarted {
            frame: "".into(),
            node_id: node.into(),
            exec_id: "e".into(),
            kind: kind.into(),
            title: node.into(),
            attempt: 1,
        }
    }

    fn succeeded(node: &str, outputs: serde_json::Value) -> Event {
        let mut variables = Variables::new();
        if let Some(map) = outputs.as_object() {
            for (name, value) in map {
                variables.insert(name.clone(), Value::from_json(value.clone()));
            }
        }
        Event::NodeSucceeded {
            frame: "".into(),
            node_id: node.into(),
            exec_id: "e".into(),
            outputs: variables,
            branch: None,
            usage: None,
            metadata: Default::default(),
            elapsed_ms: 1,
        }
    }

    fn trace() -> Json {
        let mut recorder = Recorder::new();
        recorder.observe(&Event::RunStarted { run_id: "r1".into(), resumed: false });
        recorder.observe(&started("sql", "http-request"));
        recorder.observe(&started("facts", "fact-set"));
        recorder.observe(&succeeded(
            "facts",
            json!({ "facts": [{ "id": "rev", "label": "Revenue", "value": 1234.5, "unit": "IDR",
                "source": { "node": "sql", "query": "SELECT 1", "at": "2026-12-08T10:00:00Z" } }] }),
        ));
        recorder.observe(&started("write", "llm"));
        recorder.observe(&succeeded(
            "write",
            json!({ "grounded": false, "cited": ["rev"], "sources": "",
                "unsupported": [{ "field": "text", "number": "9", "sentence": "Costs were 9.", "reason": "unsourced", "message": "9 has no source" }] }),
        ));
        recorder.finish()
    }

    #[test]
    fn a_trace_links_facts_to_their_sources_and_narratives() {
        let trace = trace();
        assert_eq!(trace["run_id"], "r1");
        assert_eq!(trace["facts"][0]["source"]["kind"], "http-request");
        assert_eq!(trace["facts"][0]["cited_by"], json!(["write"]));
        assert_eq!(trace["summary"], json!({ "facts": 1, "narratives": 1, "problems": 1 }));
    }

    #[test]
    fn the_report_and_one_fact_read_for_a_person() {
        let trace = trace();
        let report = render_report(&trace);
        assert!(report.contains("rev: Revenue = 1234.5 IDR (node sql, query \"SELECT 1\""), "{report}");
        assert!(report.contains("1 figure(s) without a source"), "{report}");
        assert!(report.contains("[unsourced] 9 has no source: \"Costs were 9.\""), "{report}");
        let fact = render_fact(&trace, "rev").unwrap_or_default();
        assert!(fact.contains("cited by write"), "{fact}");
        assert!(render_fact(&trace, "nope").is_none());
    }

    #[test]
    fn a_figure_finds_the_facts_that_hold_it() {
        let trace = trace();
        assert_eq!(fact_ids(&trace), ["rev"]);
        assert_eq!(facts_of_figure(&trace, "1,234.5").len(), 1);
        assert!(facts_of_figure(&trace, "77").is_empty());
    }

    #[test]
    fn a_run_without_facts_records_nothing() {
        let mut recorder = Recorder::new();
        recorder.observe(&started("a", "llm"));
        recorder.observe(&succeeded("a", json!({ "text": "hi" })));
        assert!(recorder.is_empty());
    }
}
