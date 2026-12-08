//! `fact-set`: the facts of a report, each with an id, its value and where it came from.
//!
//! A report is only trusted when every figure can be traced to the query, the file or the node
//! that produced it. This node collects the figures of the data nodes into one list of facts:
//!
//! ```yaml
//! - id: facts
//!   type: fact-set
//!   facts:
//!     - id: revenue_total
//!       label: Total revenue
//!       value: [sql, rows, "0", total]       # the value, read from an earlier node
//!       unit: IDR
//!       source:                              # all optional
//!         query: "{{#sql.query#}}"           # templates, rendered when the node runs
//!         file: orders.csv
//!         row: 1
//!         column: total
//! ```
//!
//! The source of a fact is its `node` (the node its value selector names, unless `source.node`
//! says otherwise), what the node read (`query`, `file`), where in it (`row`, `column`) and when
//! the node collected it (`at`, UTC). The ids are what a model's narrative cites
//! (`grounding.cite` of the `llm` node) and what `graphrt trace` looks up.
//!
//! A fact whose value is missing fails the node (kind `fact_missing`), or is left out with
//! `on_missing: skip` and named in `skipped`: a figure nobody could read must not be reported.
//!
//! Outputs: `facts` (`[{id, label?, value, unit?, source}]`), `count`, `skipped` (ids) and
//! `listing` (one fact per line, `[[revenue_total]] Total revenue: 1234 IDR`, for a prompt).

use std::fmt::Write as _;

use futures::future::BoxFuture;
use serde::Deserialize;

use crate::dsl::NodeDoc;
use crate::node::{ConfigError, Node, NodeContext, NodeError, NodeOutput, NodeResult};
use crate::pool::{Selector, VariablePool};
use crate::template::Template;
use crate::value::Value;

/// Error kind of a fact whose value is missing.
pub const MISSING: &str = "fact_missing";

/// What happens to a fact without a value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnMissing {
    /// The node fails (default).
    #[default]
    Error,
    /// The fact is left out and named in `skipped`.
    Skip,
}

/// Where a fact came from, as written.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceSpec {
    /// The node the value came from. Default: the node of the `value` selector.
    #[serde(default)]
    pub node: Option<String>,
    /// The query that produced it, a template.
    #[serde(default)]
    pub query: Option<String>,
    /// The file it was read from, a template.
    #[serde(default)]
    pub file: Option<String>,
    /// The row in the query result or file, a template (or a number).
    #[serde(default)]
    pub row: Option<Scalar>,
    /// The column in the query result or file, a template.
    #[serde(default)]
    pub column: Option<String>,
}

/// A number or a text, as written.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum Scalar {
    Number(i64),
    Text(String),
}

/// One fact as written.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactSpec {
    /// What a narrative cites: letters, digits, `_`, `-` and `.`.
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    pub value: Selector,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub source: SourceSpec,
}

/// `fact-set` configuration as written.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactSetConfig {
    pub facts: Vec<FactSpec>,
    #[serde(default)]
    pub on_missing: OnMissing,
}

/// The `fact-set` node.
#[derive(Debug)]
pub struct FactSetNode {
    config: FactSetConfig,
}

/// Whether `id` may be cited: it must survive being written in a sentence between `[[` and `]]`.
pub fn is_fact_id(id: &str) -> bool {
    !id.is_empty()
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
}

impl FactSetNode {
    pub fn new(doc: &NodeDoc, config: FactSetConfig) -> Result<Self, ConfigError> {
        if config.facts.is_empty() {
            return Err(ConfigError::new(doc, "give at least one fact").at_field("facts"));
        }
        let mut seen: Vec<&str> = Vec::with_capacity(config.facts.len());
        for (index, fact) in config.facts.iter().enumerate() {
            let at = format!("facts[{index}].id");
            if !is_fact_id(&fact.id) {
                return Err(ConfigError::new(
                    doc,
                    format!("`{}` cannot be an id: use letters, digits, `_`, `-` and `.`", fact.id),
                )
                .at_field(at));
            }
            if seen.contains(&fact.id.as_str()) {
                return Err(ConfigError::new(doc, format!("two facts have the id `{}`", fact.id)).at_field(at));
            }
            seen.push(&fact.id);
        }
        Ok(Self { config })
    }

    fn render(pool: &VariablePool, template: &Option<String>) -> Option<Value> {
        template.as_deref().map(|text| Value::from(Template::parse(text).render(pool)))
    }

    fn collect(&self, pool: &VariablePool, at_ms: u64) -> Result<NodeOutput, NodeError> {
        let at = rfc3339(at_ms);
        let mut facts = Vec::with_capacity(self.config.facts.len());
        let mut skipped = Vec::new();
        let mut listing = String::new();
        for spec in &self.config.facts {
            let value = pool.get(&spec.value).filter(|value| !matches!(value, Value::Null | Value::Secret(_)));
            let Some(value) = value else {
                if self.config.on_missing == OnMissing::Skip {
                    skipped.push(Value::from(spec.id.as_str()));
                    continue;
                }
                return Err(NodeError::new(
                    MISSING,
                    format!("fact `{}` has no value: `{}` is missing", spec.id, spec.value),
                ));
            };
            let node = spec.source.node.clone().unwrap_or_else(|| spec.value.namespace().to_owned());
            let mut source = vec![("node", Value::from(node)), ("at", Value::from(at.as_str()))];
            for (name, rendered) in
                [("query", Self::render(pool, &spec.source.query)), ("file", Self::render(pool, &spec.source.file))]
            {
                if let Some(rendered) = rendered {
                    source.push((name, rendered));
                }
            }
            match &spec.source.row {
                Some(Scalar::Number(row)) => source.push(("row", Value::Int(*row))),
                Some(Scalar::Text(text)) => {
                    source.push(("row", Value::from(Template::parse(text).render(pool))));
                }
                None => {}
            }
            if let Some(column) = Self::render(pool, &spec.source.column) {
                source.push(("column", column));
            }
            let mut entries = vec![("id", Value::from(spec.id.as_str()))];
            if let Some(label) = &spec.label {
                entries.push(("label", Value::from(label.as_str())));
            }
            let _ = write!(listing, "[[{}]] ", spec.id);
            if let Some(label) = &spec.label {
                let _ = write!(listing, "{label}: ");
            }
            listing.push_str(&value.to_text());
            if let Some(unit) = &spec.unit {
                let _ = write!(listing, " {unit}");
                entries.push(("unit", Value::from(unit.as_str())));
            }
            listing.push('\n');
            entries.push(("value", value));
            entries.push(("source", Value::object(source)));
            facts.push(Value::object(entries));
        }
        let count = i64::try_from(facts.len()).unwrap_or(i64::MAX);
        Ok(NodeOutput::new()
            .with("facts", Value::array(facts))
            .with("count", Value::Int(count))
            .with("skipped", Value::array(skipped))
            .with("listing", listing.trim_end().to_owned()))
    }
}

impl Node for FactSetNode {
    fn run(&self, ctx: NodeContext) -> BoxFuture<'_, NodeResult> {
        Box::pin(async move { self.collect(&ctx.pool, ctx.clock.now_ms()).map(Into::into) })
    }

    fn inputs(&self) -> Vec<Selector> {
        let mut inputs = Vec::new();
        for fact in &self.config.facts {
            inputs.push(fact.value.clone());
            let templates = [&fact.source.query, &fact.source.file, &fact.source.column].into_iter().flatten().chain(
                match &fact.source.row {
                    Some(Scalar::Text(text)) => Some(text),
                    _ => None,
                },
            );
            for text in templates {
                inputs.extend(Template::parse(text).selectors().cloned());
            }
        }
        inputs
    }
}

/// A fact (an item of `facts`, as JSON) in one line for a reader: its id, label, value and
/// where it came from.
pub fn describe(fact: &serde_json::Value) -> String {
    let text = |value: &serde_json::Value| match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let mut line = fact.get("id").map(text).unwrap_or_default();
    line.push_str(": ");
    if let Some(label) = fact.get("label") {
        let _ = write!(line, "{} = ", text(label));
    }
    line.push_str(&fact.get("value").map(text).unwrap_or_default());
    if let Some(unit) = fact.get("unit") {
        let _ = write!(line, " {}", text(unit));
    }
    let source = fact.get("source");
    let part = |name: &str| source.and_then(|source| source.get(name)).map(text);
    let mut origin = Vec::new();
    if let Some(node) = part("node") {
        origin.push(format!("node {node}"));
    }
    if let Some(query) = part("query") {
        origin.push(format!("query \"{query}\""));
    }
    if let Some(file) = part("file") {
        origin.push(format!("file {file}"));
    }
    if let Some(row) = part("row") {
        origin.push(format!("row {row}"));
    }
    if let Some(column) = part("column") {
        origin.push(format!("column {column}"));
    }
    if let Some(at) = part("at") {
        origin.push(at);
    }
    if origin.is_empty() {
        line.push_str(" (no source)");
    } else {
        let _ = write!(line, " ({})", origin.join(", "));
    }
    line
}

/// `ms` since the Unix epoch as `2026-12-08T10:30:00Z`.
pub fn rfc3339(ms: u64) -> String {
    let seconds = ms / 1000;
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let shifted = i64::try_from(days).unwrap_or(0) + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rest / 3600, rest % 3600 / 60, rest % 60)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn node(config: serde_json::Value) -> Result<FactSetNode, ConfigError> {
        let doc = NodeDoc::new("facts", "fact-set", config);
        FactSetNode::new(&doc, crate::node::parse_config(&doc)?)
    }

    fn pool() -> VariablePool {
        let mut pool = VariablePool::new();
        pool.insert(
            "sql",
            "rows",
            Value::from_json(json!([{ "store": "Dago", "revenue": 1234.5 }, { "store": "Braga", "revenue": 800 }])),
        );
        pool.insert("sql", "query", Value::from("SELECT store, revenue FROM sales"));
        pool
    }

    #[test]
    fn a_fact_carries_its_value_and_where_it_came_from() {
        let facts = node(json!({ "facts": [{
            "id": "revenue.dago", "label": "Dago revenue", "value": ["sql", "rows", "0", "revenue"], "unit": "IDR",
            "source": { "query": "{{#sql.query#}}", "row": 1, "column": "revenue" }
        }] }))
        .unwrap();
        let out = facts.collect(&pool(), 1_796_726_400_000).unwrap();
        let fact = out.outputs["facts"].to_json();
        assert_eq!(fact[0]["id"], "revenue.dago");
        assert_eq!(fact[0]["value"], 1234.5);
        assert_eq!(fact[0]["source"]["node"], "sql");
        assert_eq!(fact[0]["source"]["query"], "SELECT store, revenue FROM sales");
        assert_eq!(fact[0]["source"]["row"], 1);
        assert_eq!(fact[0]["source"]["column"], "revenue");
        assert_eq!(fact[0]["source"]["at"], "2026-12-08T10:40:00Z");
        assert_eq!(out.outputs["listing"].to_json(), "[[revenue.dago]] Dago revenue: 1234.5 IDR");
    }

    #[test]
    fn a_missing_value_fails_unless_skipped() {
        let config = |on_missing: &str| {
            json!({ "on_missing": on_missing, "facts": [
                { "id": "a", "value": ["sql", "rows", "0", "revenue"] },
                { "id": "b", "value": ["sql", "rows", "9", "revenue"] }
            ] })
        };
        let error = node(config("error")).unwrap().collect(&pool(), 0).unwrap_err();
        assert_eq!(error.kind, MISSING);
        let out = node(config("skip")).unwrap().collect(&pool(), 0).unwrap();
        assert_eq!(out.outputs["count"].to_json(), 1);
        assert_eq!(out.outputs["skipped"].to_json(), json!(["b"]));
    }

    #[test]
    fn bad_and_repeated_ids_are_refused() {
        for (id, other) in [("has space", "x"), ("[[a]]", "x"), ("a", "a"), ("", "x")] {
            let config = json!({ "facts": [
                { "id": id, "value": ["sql", "rows"] }, { "id": other, "value": ["sql", "query"] }
            ] });
            assert!(node(config).is_err(), "{id} {other}");
        }
    }

    #[test]
    fn dates_are_utc() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400_000), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn the_inputs_include_what_the_sources_read() {
        let inputs =
            node(json!({ "facts": [{ "id": "a", "value": ["sql", "rows"], "source": { "query": "{{#q.text#}}" } }] }))
                .unwrap()
                .inputs();
        assert_eq!(inputs.len(), 2);
    }
}
