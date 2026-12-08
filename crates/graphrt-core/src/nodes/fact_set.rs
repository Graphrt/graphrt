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
//! A table of a query or a file becomes facts too, one per cell (`tables`, below), and a query a
//! SQL node ran is recorded as the source without the author writing it (`capture_sql`).
//!
//! ```yaml
//!   tables:
//!     - id: sales                    # facts are `sales.<key>.<column>`
//!       from: [sql, rows]            # a list of rows (objects)
//!       key: store                   # the column that names a row (default: the row number)
//!       columns: [revenue, orders]   # the cells that are facts
//!       unit: { revenue: IDR }
//!       max: 200                     # most facts of the table (default 200), see `on_over`
//! ```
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
    /// The parameters of the query, templates. A value that is a secret is shown as such.
    #[serde(default)]
    pub params: Option<Vec<serde_json::Value>>,
    /// Which database the query ran on, without credentials (a template).
    #[serde(default)]
    pub connection: Option<String>,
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

/// What happens when a table has more facts than its `max`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnOver {
    /// The node fails (default): a report must not silently lose rows.
    #[default]
    Error,
    /// The first facts are kept and the rest named in `truncated`.
    Truncate,
}

/// The cells of a table (a query result, a file) as facts.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TableSpec {
    /// The start of every id: `<id>.<key>.<column>`.
    pub id: String,
    /// The list of rows (objects).
    pub from: Selector,
    /// The column whose value names a row in the id. Default: the row number, from 1.
    #[serde(default)]
    pub key: Option<String>,
    /// The cells that are facts.
    pub columns: Vec<String>,
    /// Unit by column.
    #[serde(default)]
    pub unit: std::collections::BTreeMap<String, String>,
    /// Where the rows came from (`row` and `column` are filled in per cell).
    #[serde(default)]
    pub source: SourceSpec,
    /// Most facts of this table.
    #[serde(default)]
    pub max: Option<usize>,
    #[serde(default)]
    pub on_over: OnOver,
}

/// Facts a table makes when it has no `max`.
pub const DEFAULT_TABLE_FACTS: usize = 200;
/// Most facts a node makes, whatever `max` says.
pub const MAX_FACTS: usize = 5000;
/// Error kind of a table that has more facts than its limit.
pub const OVER: &str = "fact_limit";

/// `fact-set` configuration as written.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactSetConfig {
    #[serde(default)]
    pub facts: Vec<FactSpec>,
    /// Tables whose cells are facts.
    #[serde(default)]
    pub tables: Vec<TableSpec>,
    #[serde(default)]
    pub on_missing: OnMissing,
    /// Records the query, parameters and connection of a SQL node as the source of a fact read
    /// from it, unless the fact says its own (default true).
    #[serde(default = "yes")]
    pub capture_sql: bool,
}

fn yes() -> bool {
    true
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

/// Letters, digits, `_`, `-` and `.` of `text`; any other run becomes one `_`.
fn id_part(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '.') {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_owned()
}

/// A parameter of a query, rendered: a secret is never shown.
fn render_param(pool: &VariablePool, param: &serde_json::Value) -> Value {
    match param {
        serde_json::Value::String(text) => {
            let template = Template::parse(text);
            if template.selectors().any(|selector| matches!(pool.get(selector), Some(Value::Secret(_)))) {
                return Value::from("[secret]");
            }
            Value::from(template.render(pool))
        }
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => Value::from("[structured]"),
        other => Value::from_json(other.clone()),
    }
}

/// The `source` of a fact: what was read, where in it, and when.
struct Origin<'a> {
    node: String,
    at: &'a str,
}

impl FactSetNode {
    pub fn new(doc: &NodeDoc, config: FactSetConfig) -> Result<Self, ConfigError> {
        if config.facts.is_empty() && config.tables.is_empty() {
            return Err(ConfigError::new(doc, "give at least one fact or table").at_field("facts"));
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
        for (index, table) in config.tables.iter().enumerate() {
            let at = format!("tables[{index}]");
            if !is_fact_id(&table.id) {
                return Err(ConfigError::new(
                    doc,
                    format!("`{}` cannot start an id: use letters, digits, `_`, `-` and `.`", table.id),
                )
                .at_field(format!("{at}.id")));
            }
            if table.columns.is_empty() {
                return Err(ConfigError::new(doc, "name the columns that are facts").at_field(format!("{at}.columns")));
            }
            if table.max == Some(0) || table.max.is_some_and(|max| max > MAX_FACTS) {
                return Err(ConfigError::new(doc, format!("`max` is 1 to {MAX_FACTS}")).at_field(format!("{at}.max")));
            }
            if seen.iter().any(|known| known.starts_with(&format!("{}.", table.id))) {
                return Err(ConfigError::new(doc, format!("a fact id starts with `{}.`, the id of a table", table.id))
                    .at_field(format!("{at}.id")));
            }
        }
        Ok(Self { config })
    }

    fn render(pool: &VariablePool, template: &Option<String>) -> Option<Value> {
        template.as_deref().map(|text| Value::from(Template::parse(text).render(pool)))
    }

    /// The `source` entries every fact has, then those the author gave.
    fn source(pool: &VariablePool, origin: &Origin<'_>, spec: &SourceSpec) -> Vec<(&'static str, Value)> {
        let mut source = vec![("node", Value::from(origin.node.as_str())), ("at", Value::from(origin.at))];
        for (name, rendered) in [
            ("query", Self::render(pool, &spec.query)),
            ("connection", Self::render(pool, &spec.connection)),
            ("file", Self::render(pool, &spec.file)),
        ] {
            if let Some(rendered) = rendered {
                source.push((name, rendered));
            }
        }
        if let Some(params) = &spec.params {
            source.push(("params", Value::array(params.iter().map(|param| render_param(pool, param)))));
        }
        match &spec.row {
            Some(Scalar::Number(row)) => source.push(("row", Value::Int(*row))),
            Some(Scalar::Text(text)) => source.push(("row", Value::from(Template::parse(text).render(pool)))),
            None => {}
        }
        if let Some(column) = Self::render(pool, &spec.column) {
            source.push(("column", column));
        }
        source
    }

    fn collect(&self, pool: &VariablePool, at_ms: u64) -> Result<NodeOutput, NodeError> {
        let at = rfc3339(at_ms);
        let mut facts = Vec::with_capacity(self.config.facts.len());
        let mut skipped = Vec::new();
        let mut truncated = Vec::new();
        let mut ids: std::collections::HashSet<String> = self.config.facts.iter().map(|fact| fact.id.clone()).collect();
        let mut listing = String::new();
        let add = |facts: &mut Vec<Value>,
                   listing: &mut String,
                   id: &str,
                   label: Option<&str>,
                   value: Value,
                   unit: Option<&str>,
                   source| {
            let mut entries = vec![("id", Value::from(id))];
            if let Some(label) = label {
                entries.push(("label", Value::from(label)));
            }
            let _ = write!(listing, "[[{id}]] ");
            if let Some(label) = label {
                let _ = write!(listing, "{label}: ");
            }
            listing.push_str(&value.to_text());
            if let Some(unit) = unit {
                let _ = write!(listing, " {unit}");
                entries.push(("unit", Value::from(unit)));
            }
            listing.push('\n');
            entries.push(("value", value));
            entries.push(("source", Value::object::<&str>(source)));
            facts.push(Value::object(entries));
        };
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
            let source = Self::source(pool, &Origin { node, at: &at }, &spec.source);
            add(&mut facts, &mut listing, &spec.id, spec.label.as_deref(), value, spec.unit.as_deref(), source);
        }
        for table in &self.config.tables {
            let limit = table.max.unwrap_or(DEFAULT_TABLE_FACTS).min(MAX_FACTS);
            let rows = match pool.get(&table.from) {
                Some(Value::Array(rows)) => rows,
                _ => {
                    return Err(NodeError::new(
                        MISSING,
                        format!("table `{}`: `{}` is not a list of rows", table.id, table.from),
                    ));
                }
            };
            let node = table.source.node.clone().unwrap_or_else(|| table.from.namespace().to_owned());
            let origin = Origin { node, at: &at };
            let mut made = 0usize;
            for (index, row) in rows.iter().enumerate() {
                let number = index + 1;
                let Some(cells) = row.as_object() else {
                    return Err(NodeError::new(
                        MISSING,
                        format!("table `{}`: row {number} is not an object", table.id),
                    ));
                };
                let key = match &table.key {
                    Some(column) => match cells.get(column).filter(|cell| is_cell(cell)) {
                        Some(cell) => id_part(&cell.to_text()),
                        None => {
                            return Err(NodeError::new(
                                MISSING,
                                format!("table `{}`: row {number} has no value in the key column `{column}`", table.id),
                            ));
                        }
                    },
                    None => number.to_string(),
                };
                let key = if key.is_empty() { number.to_string() } else { key };
                for column in &table.columns {
                    let id = format!("{}.{key}.{}", table.id, id_part(column));
                    let Some(cell) = cells.get(column).filter(|cell| is_cell(cell)) else {
                        if self.config.on_missing == OnMissing::Skip {
                            skipped.push(Value::from(id));
                            continue;
                        }
                        return Err(NodeError::new(
                            MISSING,
                            format!("fact `{id}` has no value: row {number} of `{}` has no `{column}`", table.from),
                        ));
                    };
                    if made >= limit || facts.len() >= MAX_FACTS {
                        if table.on_over == OnOver::Truncate {
                            truncated.push(Value::from(id));
                            continue;
                        }
                        return Err(NodeError::fatal(
                            OVER,
                            format!(
                                "table `{}` has more than {limit} facts: raise `max` (at most {MAX_FACTS}), choose fewer columns or rows, or set `on_over: truncate`",
                                table.id
                            ),
                        ));
                    }
                    if !ids.insert(id.clone()) {
                        return Err(NodeError::fatal(
                            "fact_duplicate",
                            format!("two facts have the id `{id}`: name a `key` column with distinct values"),
                        ));
                    }
                    let mut spec = table.source.clone();
                    spec.row = Some(Scalar::Number(i64::try_from(number).unwrap_or(i64::MAX)));
                    spec.column = Some(column.clone());
                    let source = Self::source(pool, &origin, &spec);
                    let label = match &table.key {
                        Some(_) => format!("{column} ({key})"),
                        None => format!("{column} (row {number})"),
                    };
                    add(
                        &mut facts,
                        &mut listing,
                        &id,
                        Some(&label),
                        cell.clone(),
                        table.unit.get(column).map(String::as_str),
                        source,
                    );
                    made += 1;
                }
            }
        }
        let count = i64::try_from(facts.len()).unwrap_or(i64::MAX);
        Ok(NodeOutput::new()
            .with("facts", Value::array(facts))
            .with("count", Value::Int(count))
            .with("skipped", Value::array(skipped))
            .with("truncated", Value::array(truncated))
            .with("listing", listing.trim_end().to_owned()))
    }
}

/// A cell that can be a fact: a text, a number or a flag.
fn is_cell(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Int(_) | Value::Float(_) | Value::Bool(_))
}

impl Node for FactSetNode {
    fn run(&self, ctx: NodeContext) -> BoxFuture<'_, NodeResult> {
        Box::pin(async move { self.collect(&ctx.pool, ctx.clock.now_ms()).map(Into::into) })
    }

    fn inputs(&self) -> Vec<Selector> {
        let mut inputs = Vec::new();
        let sources = |source: &SourceSpec| {
            let templates = [&source.query, &source.file, &source.column, &source.connection].into_iter().flatten();
            let rows = match &source.row {
                Some(Scalar::Text(text)) => Some(text),
                _ => None,
            };
            let params = source.params.iter().flatten().filter_map(serde_json::Value::as_str);
            let mut found = Vec::new();
            for text in templates.map(String::as_str).chain(rows.map(String::as_str)).chain(params) {
                found.extend(Template::parse(text).selectors().cloned());
            }
            found
        };
        for fact in &self.config.facts {
            inputs.push(fact.value.clone());
            inputs.extend(sources(&fact.source));
        }
        for table in &self.config.tables {
            inputs.push(table.from.clone());
            inputs.extend(sources(&table.source));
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
    if let Some(connection) = part("connection") {
        origin.push(format!("connection {connection}"));
    }
    if let Some(params) = source.and_then(|source| source.get("params")) {
        origin.push(format!("params {params}"));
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

/// Whether a node is a SQL node: a plugin of a database (`postgres.query`) or a `sql` kind, with
/// the statement in `sql` or `query`.
fn sql_of(doc: &NodeDoc) -> Option<&str> {
    const DATABASES: [&str; 11] = [
        "postgres",
        "mysql",
        "sqlite",
        "duckdb",
        "clickhouse",
        "bigquery",
        "snowflake",
        "mssql",
        "oracle",
        "mariadb",
        "sql",
    ];
    let plugin = doc.kind.split('.').next().unwrap_or_default();
    let operation = doc.kind.rsplit('.').next().unwrap_or_default();
    let is_sql = DATABASES.contains(&plugin) && !matches!(operation, "execute" | "schema" | "tables" | "columns");
    if !is_sql {
        return None;
    }
    doc.config.get("sql").or_else(|| doc.config.get("query")).and_then(serde_json::Value::as_str)
}

/// A URL or DSN without credentials: no user, no password and no query string.
pub fn without_credentials(address: &str) -> String {
    let (scheme, rest) = match address.split_once("://") {
        Some((scheme, rest)) => (format!("{scheme}://"), rest),
        None => (String::new(), address),
    };
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (authority, path) = rest.split_once('/').map_or((rest, ""), |(authority, path)| (authority, path));
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    if path.is_empty() { format!("{scheme}{host}") } else { format!("{scheme}{host}/{path}") }
}

/// What a SQL node says about the database it uses, without credentials.
fn connection_of(doc: &NodeDoc) -> String {
    let plugin = doc.kind.split('.').next().unwrap_or_default();
    let mut text = plugin.to_owned();
    for key in
        ["host", "port", "database", "db", "dataset", "project", "schema", "warehouse", "account", "path", "file"]
    {
        if let Some(value) = doc.config.get(key).and_then(serde_json::Value::as_str) {
            let _ = write!(text, " {key}={value}");
        }
    }
    for key in ["url", "dsn", "connection_string", "connection"] {
        if let Some(value) = doc.config.get(key).and_then(serde_json::Value::as_str) {
            // A template is rendered when the node runs, where a secret shows as such.
            let shown = if value.contains("{{") { value.to_owned() } else { without_credentials(value) };
            let _ = write!(text, " {key}={shown}");
        }
    }
    text
}

/// Writes the query, the parameters and the connection of a SQL node into the `source` of every
/// fact (and table) of a `fact-set` node that reads from it, unless the fact says its own. Done
/// when a document is read, so what the SQL node ran is in the trace without the author writing it
/// twice. Turned off by `capture_sql: false`.
pub(crate) fn capture_sql(nodes: &mut [NodeDoc]) {
    let sources: Vec<(String, String, Option<serde_json::Value>, String)> = nodes
        .iter()
        .filter_map(|doc| {
            let sql = sql_of(doc)?.to_owned();
            Some((doc.id.clone(), sql, doc.config.get("params").cloned(), connection_of(doc)))
        })
        .collect();
    if sources.is_empty() {
        return;
    }
    for doc in nodes.iter_mut().filter(|doc| doc.kind == "fact-set") {
        if doc.config.get("capture_sql") == Some(&serde_json::Value::Bool(false)) {
            continue;
        }
        for (list, key) in [("facts", "value"), ("tables", "from")] {
            let Some(serde_json::Value::Array(items)) = doc.config.get_mut(list) else { continue };
            for item in items.iter_mut().filter_map(serde_json::Value::as_object_mut) {
                let namespace = item
                    .get(key)
                    .and_then(|selector| serde_json::from_value::<Selector>(selector.clone()).ok())
                    .map(|selector| selector.namespace().to_owned());
                let node = item.get("source").and_then(|source| source.get("node")).and_then(serde_json::Value::as_str);
                let Some((_, sql, params, connection)) =
                    sources.iter().find(|(id, ..)| Some(id.as_str()) == node.or(namespace.as_deref()))
                else {
                    continue;
                };
                let source = item.entry("source").or_insert_with(|| serde_json::json!({}));
                let Some(source) = source.as_object_mut() else { continue };
                if !source.contains_key("query") {
                    source.insert("query".into(), sql.clone().into());
                    if let Some(params @ serde_json::Value::Array(_)) = params {
                        source.entry("params").or_insert_with(|| params.clone());
                    }
                    source.entry("connection").or_insert_with(|| connection.clone().into());
                }
            }
        }
    }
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

    fn table_pool() -> VariablePool {
        let mut pool = pool();
        pool.insert(
            "sql",
            "rows",
            Value::from_json(json!([
                { "store": "Dago Atas", "revenue": 1234.5, "orders": 12, "note": null },
                { "store": "Braga", "revenue": 800, "orders": 7, "note": "x" }
            ])),
        );
        pool
    }

    fn table(extra: serde_json::Value) -> serde_json::Value {
        let mut table =
            json!({ "id": "sales", "from": ["sql", "rows"], "key": "store", "columns": ["revenue", "orders"] });
        if let (Some(table), Some(extra)) = (table.as_object_mut(), extra.as_object()) {
            table.extend(extra.clone());
        }
        json!({ "tables": [table] })
    }

    #[test]
    fn a_table_makes_one_fact_per_chosen_cell_with_its_row_and_column() {
        let config = table(json!({ "unit": { "revenue": "IDR" }, "source": { "query": "{{#sql.query#}}" } }));
        let out = node(config).unwrap().collect(&table_pool(), 0).unwrap();
        let facts = out.outputs["facts"].to_json();
        let ids: Vec<&str> = facts.as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(
            ids,
            ["sales.Dago_Atas.revenue", "sales.Dago_Atas.orders", "sales.Braga.revenue", "sales.Braga.orders"]
        );
        assert_eq!(facts[0]["value"], 1234.5);
        assert_eq!(facts[0]["unit"], "IDR");
        assert_eq!(facts[0]["source"]["row"], 1);
        assert_eq!(facts[0]["source"]["column"], "revenue");
        assert_eq!(facts[2]["source"]["row"], 2);
        assert_eq!(facts[2]["source"]["query"], "SELECT store, revenue FROM sales");
        assert_eq!(facts[1]["label"], "orders (Dago_Atas)");
    }

    #[test]
    fn a_table_without_a_key_names_rows_by_number() {
        let config = json!({ "tables": [{ "id": "t", "from": ["sql", "rows"], "columns": ["orders"] }] });
        let out = node(config).unwrap().collect(&table_pool(), 0).unwrap();
        assert_eq!(out.outputs["facts"].to_json()[1]["id"], "t.2.orders");
    }

    #[test]
    fn a_table_over_its_limit_fails_unless_it_truncates() {
        let error = node(table(json!({ "max": 3 }))).unwrap().collect(&table_pool(), 0).unwrap_err();
        assert_eq!(error.kind, OVER);
        assert!(error.message.contains("more than 3"), "{}", error.message);
        let out = node(table(json!({ "max": 3, "on_over": "truncate" }))).unwrap().collect(&table_pool(), 0).unwrap();
        assert_eq!(out.outputs["count"].to_json(), 3);
        assert_eq!(out.outputs["truncated"].to_json(), json!(["sales.Braga.orders"]));
        assert!(node(table(json!({ "max": 0 }))).is_err());
        assert!(node(table(json!({ "max": 5001 }))).is_err());
    }

    #[test]
    fn a_missing_cell_a_repeated_key_and_a_bad_table_are_refused() {
        let error = node(table(json!({ "columns": ["note"] }))).unwrap().collect(&table_pool(), 0).unwrap_err();
        assert_eq!(error.kind, MISSING);
        let out = node(table(json!({ "columns": ["note"], "on_missing": "skip" })));
        assert!(out.is_err(), "on_missing is a node option, not a table one");
        let mut pool = table_pool();
        pool.insert("sql", "rows", Value::from_json(json!([{ "store": "A b", "n": 1 }, { "store": "A_b", "n": 2 }])));
        let error = node(table(json!({ "columns": ["n"] }))).unwrap().collect(&pool, 0).unwrap_err();
        assert_eq!(error.kind, "fact_duplicate");
        let mut pool = table_pool();
        pool.insert("sql", "rows", Value::from("not rows"));
        assert_eq!(node(table(json!({}))).unwrap().collect(&pool, 0).unwrap_err().kind, MISSING);
        assert!(node(json!({ "tables": [{ "id": "t", "from": ["sql", "rows"], "columns": [] }] })).is_err());
    }

    fn sql_docs(sql_config: serde_json::Value, facts: serde_json::Value) -> Vec<NodeDoc> {
        vec![
            NodeDoc::new("db", "postgres.query", sql_config),
            NodeDoc::new("facts", "fact-set", facts),
            NodeDoc::new("other", "code", json!({})),
        ]
    }

    #[test]
    fn the_query_of_a_sql_node_becomes_the_source_of_its_facts() {
        let mut docs = sql_docs(
            json!({ "sql": "SELECT sum(total) FROM orders WHERE region = $1", "params": ["{{#start.region#}}", 7],
                    "url": "postgres://app:hunter2@db.example.com:5432/sales?sslmode=require&password=hunter2" }),
            json!({ "facts": [
                { "id": "a", "value": ["db", "data", "rows", "0", "total"] },
                { "id": "b", "value": ["other", "x"] },
                { "id": "c", "value": ["db", "data"], "source": { "query": "mine" } }
            ] }),
        );
        capture_sql(&mut docs);
        let facts = &docs[1].config["facts"];
        assert_eq!(facts[0]["source"]["query"], "SELECT sum(total) FROM orders WHERE region = $1");
        assert_eq!(facts[0]["source"]["params"], json!(["{{#start.region#}}", 7]));
        let connection = facts[0]["source"]["connection"].as_str().unwrap();
        assert_eq!(connection, "postgres url=postgres://db.example.com:5432/sales");
        assert!(!connection.contains("hunter2") && !connection.contains("app:"));
        assert!(facts[1]["source"].is_null(), "a node that is no SQL node adds nothing");
        assert_eq!(facts[2]["source"]["query"], "mine");
        assert!(facts[2]["source"].get("params").is_none(), "a fact with its own query keeps it alone");
    }

    #[test]
    fn capture_can_be_turned_off_and_writes_are_not_queries() {
        let mut docs = sql_docs(
            json!({ "sql": "SELECT 1" }),
            json!({ "capture_sql": false, "facts": [{ "id": "a", "value": ["db", "x"] }] }),
        );
        capture_sql(&mut docs);
        assert!(docs[1].config["facts"][0].get("source").is_none());
        let mut docs =
            sql_docs(json!({ "sql": "SELECT 1" }), json!({ "facts": [{ "id": "a", "value": ["db", "x"] }] }));
        docs[0].kind = "postgres.execute".into();
        capture_sql(&mut docs);
        assert!(docs[1].config["facts"][0].get("source").is_none());
    }

    #[test]
    fn a_secret_parameter_is_never_shown() {
        let mut pool = pool();
        pool.insert("env", "token", Value::Secret("sk-live-123456".into()));
        pool.insert("start", "region", Value::from("west"));
        let facts = node(json!({ "facts": [{ "id": "a", "value": ["sql", "query"],
            "source": { "query": "SELECT 1", "params": ["{{#start.region#}}", "{{#env.token#}}", 3, ["x"]] } }] }))
        .unwrap();
        let text = facts.collect(&pool, 0).unwrap().outputs["facts"].to_json().to_string();
        assert!(text.contains("west") && text.contains("[secret]"), "{text}");
        assert!(!text.contains("sk-live"), "{text}");
    }

    #[test]
    fn credentials_are_removed_from_an_address() {
        assert_eq!(without_credentials("mysql://u:p@h:3306/db?x=1#f"), "mysql://h:3306/db");
        assert_eq!(without_credentials("user:pw@host/db"), "host/db");
        assert_eq!(without_credentials("host=h"), "host=h");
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
