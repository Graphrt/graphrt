//! `cite` of a `grounding` block (feature `provenance`): a narrative cites the facts its figures
//! come from by id, and every figure must match a fact cited in its own sentence.
//!
//! ```yaml
//! grounding:
//!   check: numbers
//!   cite: { facts: [facts, facts], allow: ["2026"] }   # the list of a `fact-set` node
//!   on_fail: error
//! ```
//!
//! The model writes `Revenue was 1,234 [[revenue_total]].` (a marker may stand before or after
//! the full stop). For each sentence the figures it states are compared, as `check: numbers`
//! compares them, with the values of the facts it cites. Three findings are reported in
//! `unsupported`, each with a `message` for a reader or a revision prompt:
//!
//! - `unsourced`: a figure in a sentence that cites no fact (or only unknown ones);
//! - `mismatch`: a figure that is not the value of a fact the sentence cites;
//! - `unknown_fact`: a marker that names no fact of the list.
//!
//! `allow` lists figures as written that need no source (a year). Outputs: `cited` (the ids, in
//! the order they are first cited), `sources` (one line per cited fact: value and where it came
//! from) and, for a text answer, `text` without the markers (`draft` keeps them).

#[cfg(feature = "provenance")]
use std::collections::HashMap;

#[cfg(feature = "provenance")]
use graphrt_core::grounding::figures::Figures;
use graphrt_core::grounding::figures::NumberRules;
#[cfg(feature = "provenance")]
use graphrt_core::nodes::fact_set::{describe, is_fact_id};
use graphrt_core::value::Value;
use graphrt_core::{Selector, VariablePool};
use serde::Deserialize;

/// `cite` of a `grounding` block.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CiteConfig {
    /// The facts a narrative may cite: the `facts` output of a `fact-set` node.
    pub facts: Selector,
    /// Figures, as written, that need no source.
    #[serde(default)]
    pub allow: Vec<String>,
}

impl CiteConfig {
    /// What is wrong with the block in this build.
    pub(super) fn problem(&self) -> Option<&'static str> {
        #[cfg(feature = "provenance")]
        return None;
        #[cfg(not(feature = "provenance"))]
        return Some("`cite` needs a Graphrt build with the `provenance` feature (the default CLI has it)");
    }
}

/// Never made in a build without the `provenance` feature.
#[cfg(not(feature = "provenance"))]
pub(super) enum Citations {}

#[cfg(not(feature = "provenance"))]
impl CiteConfig {
    pub(super) fn read(&self, _pool: &VariablePool) -> Result<Citations, String> {
        Err(self.problem().unwrap_or_default().to_owned())
    }
}

#[cfg(not(feature = "provenance"))]
pub(super) fn strip(text: &str) -> String {
    text.to_owned()
}

#[cfg(not(feature = "provenance"))]
impl Citations {
    pub(super) fn check(&mut self, _: &str, _: &str, _: NumberRules, _: &mut Vec<Value>) {
        match *self {}
    }
    pub(super) fn cited(&self) -> Vec<String> {
        match *self {}
    }
    pub(super) fn sources(&self) -> String {
        match *self {}
    }
}

#[cfg(feature = "provenance")]
/// A fact of the list: the numbers its value holds and the fact itself.
struct Fact {
    figures: Figures,
    json: serde_json::Value,
}

#[cfg(feature = "provenance")]
/// The facts a narrative may cite.
pub(super) struct Citations {
    facts: HashMap<String, Fact>,
    allow: Vec<String>,
    /// Ids cited so far, first citation first.
    cited: Vec<String>,
}

#[cfg(feature = "provenance")]
/// A marker in a text: where it starts and ends, and the id.
fn markers(text: &str) -> Vec<(usize, usize, &str)> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(start) = text.get(from..).and_then(|rest| rest.find("[[")).map(|at| at + from) {
        let Some(end) = text.get(start + 2..).and_then(|rest| rest.find("]]")).map(|at| at + start + 2) else { break };
        let id = text.get(start + 2..end).map(str::trim).unwrap_or_default();
        if is_fact_id(id) {
            found.push((start, end + 2, id));
            from = end + 2;
        } else {
            from = start + 2;
        }
    }
    found
}

#[cfg(feature = "provenance")]
/// `text` without its markers (and the space before each).
pub(super) fn strip(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end, _) in markers(text) {
        out.push_str(text.get(at..start).unwrap_or_default().trim_end_matches([' ', '\t']));
        at = end;
    }
    out.push_str(text.get(at..).unwrap_or_default());
    out
}

#[cfg(feature = "provenance")]
/// A structured answer without the markers of its text fields (keys and other values stay).
pub(super) fn strip_json(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(text) => serde_json::Value::String(strip(text)),
        serde_json::Value::Array(items) => serde_json::Value::Array(items.iter().map(strip_json).collect()),
        serde_json::Value::Object(map) => {
            serde_json::Value::Object(map.iter().map(|(key, item)| (key.clone(), strip_json(item))).collect())
        }
        other => other.clone(),
    }
}

#[cfg(feature = "provenance")]
/// `text` with a marker that follows the full stop of its sentence moved before it, so that
/// "Revenue was 1,234. [[revenue_total]]" cites like "Revenue was 1,234 [[revenue_total]]."
fn attach(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end, _) in markers(text) {
        out.push_str(text.get(at..start).unwrap_or_default());
        let marker = text.get(start..end).unwrap_or_default();
        let kept = out.trim_end_matches([' ', '\t']).len();
        match out.get(..kept).and_then(|before| before.chars().last()) {
            Some(stop @ ('.' | '!' | '?')) => {
                out.truncate(kept.saturating_sub(stop.len_utf8()));
                out.push(' ');
                out.push_str(marker);
                out.push(stop);
            }
            _ => out.push_str(marker),
        }
        at = end;
    }
    out.push_str(text.get(at..).unwrap_or_default());
    out
}

#[cfg(feature = "provenance")]
impl CiteConfig {
    /// The facts, read from the pool: a list of `{id, value, ...}`. `Err` says what is wrong.
    pub(super) fn read(&self, pool: &VariablePool) -> Result<Citations, String> {
        let list = match pool.get(&self.facts) {
            Some(Value::Array(items)) => items,
            Some(_) => return Err(format!("`cite.facts` ({}) is not a list of facts", self.facts)),
            None => return Err(format!("`cite.facts` ({}) has no value: run a `fact-set` node first", self.facts)),
        };
        let mut facts = HashMap::new();
        for item in list.iter() {
            let json = item.to_json();
            let (Some(id), Some(value)) = (json.get("id").and_then(serde_json::Value::as_str), json.get("value"))
            else {
                return Err(format!("`cite.facts` ({}) holds an item without `id` and `value`", self.facts));
            };
            let mut figures = Figures::new();
            figures.add_json(value);
            facts.insert(id.to_owned(), Fact { figures, json: json.clone() });
        }
        Ok(Citations { facts, allow: self.allow.clone(), cited: Vec::new() })
    }
}

#[cfg(feature = "provenance")]
impl Citations {
    /// The findings for `text`, a field of the answer, appended to `found`.
    pub(super) fn check(&mut self, field: &str, text: &str, rules: NumberRules, found: &mut Vec<Value>) {
        let nothing = Figures::new();
        for sentence in graphrt_core::grounding::sentences(&attach(text)) {
            let ids: Vec<&str> = markers(&sentence).into_iter().map(|(_, _, id)| id).collect();
            let clean = strip(&sentence);
            let mut cited = Figures::new();
            let mut holds_any = false;
            for id in &ids {
                match self.facts.get(*id) {
                    Some(fact) => {
                        holds_any = true;
                        cited.merge(&fact.figures);
                        if !self.cited.iter().any(|known| known == id) {
                            self.cited.push((*id).to_owned());
                        }
                    }
                    None => found.push(item(
                        field,
                        &clean,
                        None,
                        "unknown_fact",
                        format!("[[{id}]] is not a fact of this report"),
                    )),
                }
            }
            let sources = if holds_any { &cited } else { &nothing };
            for number in sources.unsupported(&clean, rules) {
                if self.allow.contains(&number.number) {
                    continue;
                }
                let (reason, message) = if holds_any {
                    ("mismatch", format!("{} is not the value of the fact(s) cited: {}", number.number, ids.join(", ")))
                } else {
                    ("unsourced", format!("{} has no source: cite the fact it comes from, as [[id]]", number.number))
                };
                found.push(item(field, &number.sentence, Some(&number.number), reason, message));
            }
        }
    }

    /// The ids cited, in order.
    pub(super) fn cited(&self) -> Vec<String> {
        self.cited.clone()
    }

    /// One line per cited fact: its value and where it came from.
    pub(super) fn sources(&self) -> String {
        self.cited
            .iter()
            .filter_map(|id| self.facts.get(id))
            .map(|fact| describe(&fact.json))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(feature = "provenance")]
fn item(field: &str, sentence: &str, number: Option<&str>, reason: &str, message: String) -> Value {
    let mut entries = vec![("field", Value::from(field))];
    if let Some(number) = number {
        entries.push(("number", Value::from(number)));
    }
    entries.push(("sentence", Value::from(sentence)));
    entries.push(("reason", Value::from(reason)));
    entries.push(("message", Value::from(message)));
    Value::object(entries)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn citations(allow: &[&str]) -> Citations {
        let mut pool = VariablePool::new();
        pool.insert(
            "facts",
            "facts",
            Value::from_json(json!([
                { "id": "revenue_total", "label": "Total revenue", "value": 1234567.0, "source": { "node": "sql", "at": "2026-12-08T10:00:00Z" } },
                { "id": "growth", "value": 0.1319, "source": { "node": "sql", "at": "2026-12-08T10:00:00Z" } }
            ])),
        );
        let config = CiteConfig {
            facts: Selector::of("facts", "facts"),
            allow: allow.iter().map(|a| (*a).to_owned()).collect(),
        };
        config.read(&pool).unwrap_or_else(|e| panic!("{e}"))
    }

    fn reasons(text: &str, allow: &[&str]) -> Vec<String> {
        let mut found = Vec::new();
        let rules = NumberRules { ratios_as_percent: true, ..NumberRules::default() };
        citations(allow).check("text", text, rules, &mut found);
        found
            .iter()
            .map(|f| {
                format!(
                    "{} {}",
                    f.to_json()["reason"].as_str().unwrap_or(""),
                    f.to_json()["number"].as_str().unwrap_or("")
                )
            })
            .collect()
    }

    #[test]
    fn a_figure_that_matches_its_cited_fact_passes() {
        assert!(reasons("Revenue was 1.23 million [[revenue_total]], up 13.2% [[growth]].", &[]).is_empty());
        assert!(reasons("Revenue was 1,234,567. [[revenue_total]] Growth was 13.19% [[ growth ]].", &[]).is_empty());
    }

    #[test]
    fn a_figure_without_a_citation_or_with_the_wrong_one_is_caught() {
        assert_eq!(reasons("Revenue was 1,234,567.", &[]), ["unsourced 1,234,567"]);
        assert_eq!(reasons("Revenue was 9,999,999 [[revenue_total]].", &[]), ["mismatch 9,999,999"]);
        assert_eq!(reasons("Growth was 1,234,567 [[growth]].", &[]), ["mismatch 1,234,567"]);
    }

    #[test]
    fn an_unknown_marker_is_reported_and_leaves_the_figure_unsourced() {
        assert_eq!(reasons("Revenue was 5 million [[nope]].", &[]), ["unknown_fact ", "unsourced 5 million"]);
    }

    #[test]
    fn allowed_figures_and_words_need_no_source() {
        assert_eq!(reasons("In December 2026 revenue rose [[revenue_total]].", &["2026"]), Vec::<String>::new());
        assert_eq!(reasons("In December 2026 revenue rose.", &[]), ["unsourced 2026"]);
    }

    #[test]
    fn markers_are_stripped_from_the_text() {
        assert_eq!(strip("Revenue was 5 [[a]], and 6 [[b.c]]. Done [[ d ]]."), "Revenue was 5, and 6. Done.");
        assert_eq!(strip("An array [[1, 2]] stays"), "An array [[1, 2]] stays");
    }

    #[test]
    fn markers_are_stripped_from_every_text_field_of_a_structured_answer() {
        let answer = json!({
            "title": "Revenue [[revenue_total]]",
            "items": [{ "note": "Up 13% [[growth]]." }, 5, null],
            "[[key]]": "kept as a key"
        });
        assert_eq!(
            strip_json(&answer),
            json!({ "title": "Revenue", "items": [{ "note": "Up 13%." }, 5, null], "[[key]]": "kept as a key" })
        );
    }

    #[test]
    fn the_cited_facts_are_described() {
        let mut cites = citations(&[]);
        cites.check(
            "text",
            "Up 13% [[growth]]. Revenue 1.2 million [[revenue_total]].",
            NumberRules::default(),
            &mut Vec::new(),
        );
        assert_eq!(cites.cited(), ["growth", "revenue_total"]);
        assert!(cites.sources().contains("Total revenue"));
        assert!(cites.sources().contains("sql"));
    }
}
