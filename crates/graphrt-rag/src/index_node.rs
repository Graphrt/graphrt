//! The `knowledge-index` node: add, replace and remove knowledge base
//! documents from a workflow.
//!
//! ```yaml
//! - id: save
//!   type: knowledge-index
//!   dataset_id: wardrobe
//!   operation: upsert            # or delete
//!   document:
//!     document_id: "{{#start.item_id#}}"
//!     title: "{{#tag.structured_output.name#}}"
//!     text: "{{#describe.text#}}"
//!     metadata: { category: "{{#tag.structured_output.category#}}" }
//! ```
//!
//! Many documents come from one variable instead (`documents_selector`): an
//! object or an array of `{document_id, text, title, metadata}` objects (for
//! `delete`, document ids alone also do). Everything is checked before the
//! first write, so a batch with one bad document writes nothing. Writes go
//! through the dataset's chunking and embedder ([`crate::Ingestor`]): an
//! unchanged document is not embedded again, so a retried run is cheap.

use std::collections::HashSet;
use std::sync::Arc;

use futures::future::BoxFuture;
use graphrt_core::catalog::{NodeCategory, NodeDescriptor, OutputDescriptor};
use graphrt_core::dsl::NodeDoc;
use graphrt_core::node::{ConfigError, Node, NodeContext, NodeError, NodeOutput, NodeResult, Registry, parse_config};
use graphrt_core::template::Template;
use graphrt_core::{Selector, Value, ValueType};
use serde::Deserialize;

use crate::ingest::{Document, IngestReport};
use crate::kb::KnowledgeBase;
use crate::metering::{self, EmbeddingMeter};
use crate::pages::{PAGE_KEY, PAGES_KEY};
use crate::run_user::run_user;
use crate::types::{Metadata, PER_CHUNK_KEYS};

/// Node kind.
pub const INDEX_KIND: &str = "knowledge-index";

/// Default and largest number of documents one execution writes.
const DEFAULT_MAX_DOCUMENTS: usize = 100;
const MAX_DOCUMENTS: usize = 1000;
/// Default and largest text of one document, in characters.
const DEFAULT_MAX_TEXT_CHARS: usize = 100_000;
const MAX_TEXT_CHARS: usize = 1_000_000;
/// Limits of a document's id, title and metadata (serialized, in bytes).
const MAX_ID_CHARS: usize = 256;
const MAX_TITLE_CHARS: usize = 1000;
const MAX_METADATA_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    #[default]
    Upsert,
    Delete,
}

impl Operation {
    fn as_str(self) -> &'static str {
        match self {
            Operation::Upsert => "upsert",
            Operation::Delete => "delete",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InlineConfig {
    document_id: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    metadata: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize)]
struct Config {
    dataset_id: String,
    #[serde(default)]
    operation: Operation,
    #[serde(default)]
    document: Option<InlineConfig>,
    #[serde(default)]
    documents_selector: Option<Selector>,
    #[serde(default)]
    max_documents: Option<usize>,
    #[serde(default)]
    max_text_chars: Option<usize>,
}

/// A metadata value of an inline document: a template (a string, resolved to
/// the typed value when it is one placeholder) or a literal.
#[derive(Clone, Debug)]
enum FieldValue {
    Template(Template),
    Literal(serde_json::Value),
}

#[derive(Clone, Debug)]
enum MetadataSpec {
    /// `metadata: { key: value, ... }`
    Fields(Vec<(String, FieldValue)>),
    /// `metadata: "{{#node.object#}}"`
    Whole(Template),
}

#[derive(Clone, Debug)]
struct InlineDocument {
    document_id: Template,
    text: Option<Template>,
    title: Option<Template>,
    metadata: Option<MetadataSpec>,
}

#[derive(Clone, Debug)]
enum Source {
    Inline(InlineDocument),
    Variable(Selector),
}

/// One document as the node resolved it, before it is checked.
#[derive(Clone, Debug, Default)]
struct Entry {
    document_id: String,
    text: Option<String>,
    title: String,
    metadata: Metadata,
}

/// Writes documents to, or removes them from, a knowledge base dataset.
///
/// Outputs `stored`, `skipped` and `removed` (chunk counts, as
/// [`IngestReport`] counts them) and `document_ids`.
#[derive(Debug)]
pub struct KnowledgeIndexNode {
    dataset: String,
    operation: Operation,
    source: Source,
    max_documents: usize,
    max_text_chars: usize,
}

fn bounded(doc: &NodeDoc, name: &str, value: Option<usize>, default: usize, max: usize) -> Result<usize, ConfigError> {
    match value {
        None => Ok(default),
        Some(n) if (1..=max).contains(&n) => Ok(n),
        Some(_) => Err(ConfigError::new(doc, format!("`{name}` must be between 1 and {max}")).at_field(name)),
    }
}

impl KnowledgeIndexNode {
    /// Build from a node document.
    pub fn from_doc(doc: &NodeDoc) -> Result<Self, ConfigError> {
        let config: Config = parse_config(doc)?;
        if config.dataset_id.trim().is_empty() {
            return Err(ConfigError::new(doc, "`dataset_id` must name a dataset").at_field("dataset_id"));
        }
        let source = match (config.document, config.documents_selector) {
            (Some(inline), None) => Source::Inline(inline_document(doc, inline, config.operation)?),
            (None, Some(selector)) => Source::Variable(selector),
            _ => {
                return Err(ConfigError::new(doc, "set exactly one of `document` and `documents_selector`"));
            }
        };
        Ok(Self {
            dataset: config.dataset_id,
            operation: config.operation,
            source,
            max_documents: bounded(doc, "max_documents", config.max_documents, DEFAULT_MAX_DOCUMENTS, MAX_DOCUMENTS)?,
            max_text_chars: bounded(
                doc,
                "max_text_chars",
                config.max_text_chars,
                DEFAULT_MAX_TEXT_CHARS,
                MAX_TEXT_CHARS,
            )?,
        })
    }

    async fn execute(&self, ctx: NodeContext) -> NodeResult {
        let kb = ctx.require_service::<KnowledgeBase>("knowledge base")?;
        // What embedding the documents costs is charged to the run's budget.
        let meter = EmbeddingMeter::new(ctx.budget().and_then(graphrt_core::budget::RunBudget::remaining_cost_micros));
        let kb = kb.metered(Arc::clone(&meter));
        if !kb.contains(&self.dataset) {
            return Err(NodeError::fatal("invalid_input", format!("unknown dataset `{}`", self.dataset)));
        }
        let entries = match &self.source {
            Source::Inline(inline) => vec![resolve_inline(inline, &ctx)?],
            Source::Variable(selector) => {
                let value = ctx
                    .get(selector)
                    .ok_or_else(|| NodeError::invalid_input(format!("documents variable `{selector}` is not set")))?;
                entries_from_value(&value, self.operation)?
            }
        };
        self.check(&entries)?;
        // A `user` dataset is written for the run's user: in their partition,
        // and refused when the run has none (see `KnowledgeBase::upsert_document_as`).
        let user = if kb.is_user_scoped(&self.dataset) { run_user(&ctx)? } else { None };

        let mut total = IngestReport::default();
        let mut ids = Vec::with_capacity(entries.len());
        for entry in entries {
            let failed = |e: crate::RagError| {
                let error = metering::node_error(&ctx, &meter, e);
                let message = format!("document `{}`: {}", entry.document_id, error.message);
                error.with_message(message)
            };
            match self.operation {
                Operation::Upsert => {
                    let document = Document {
                        dataset_id: self.dataset.clone(),
                        document_id: entry.document_id.clone(),
                        title: entry.title.clone(),
                        text: entry.text.clone().unwrap_or_default(),
                        metadata: entry.metadata.clone(),
                    };
                    let report = kb.upsert_document_as(&document, user.as_deref()).await.map_err(failed)?;
                    total.stored += report.stored;
                    total.skipped += report.skipped;
                    total.removed += report.removed;
                }
                Operation::Delete => {
                    total.removed += kb
                        .delete_document_as(&self.dataset, &entry.document_id, user.as_deref())
                        .await
                        .map_err(failed)?;
                }
            }
            ids.push(Value::from(entry.document_id));
        }
        let count = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
        let documents = count(ids.len());
        let output = NodeOutput::new()
            .with("stored", count(total.stored))
            .with("skipped", count(total.skipped))
            .with("removed", count(total.removed))
            .with("document_ids", Value::array(ids))
            .meta("dataset", self.dataset.as_str())
            .meta("operation", self.operation.as_str())
            .meta("documents", documents);
        Ok(metering::with_usage(output, &meter).into())
    }

    /// Check every document before anything is written.
    fn check(&self, entries: &[Entry]) -> Result<(), NodeError> {
        if entries.len() > self.max_documents {
            return Err(NodeError::invalid_input(format!(
                "{} documents, more than `max_documents` ({})",
                entries.len(),
                self.max_documents
            )));
        }
        let mut seen = HashSet::new();
        for entry in entries {
            let id = &entry.document_id;
            if id.trim().is_empty() || id.chars().count() > MAX_ID_CHARS || id.chars().any(char::is_control) {
                return Err(NodeError::invalid_input(format!(
                    "document id `{id}` must be 1 to {MAX_ID_CHARS} characters without control characters"
                )));
            }
            if !seen.insert(id.as_str()) {
                return Err(NodeError::invalid_input(format!("document `{id}` is listed twice")));
            }
            if self.operation == Operation::Delete {
                continue;
            }
            let text = entry.text.as_deref().unwrap_or_default();
            if text.trim().is_empty() {
                return Err(NodeError::invalid_input(format!(
                    "document `{id}` has no text (use `operation: delete` to remove a document)"
                )));
            }
            let chars = text.chars().count();
            if chars > self.max_text_chars {
                return Err(NodeError::invalid_input(format!(
                    "document `{id}` has {chars} characters of text, more than `max_text_chars` ({})",
                    self.max_text_chars
                )));
            }
            if entry.title.chars().count() > MAX_TITLE_CHARS {
                return Err(NodeError::invalid_input(format!(
                    "document `{id}`: the title is longer than {MAX_TITLE_CHARS} characters"
                )));
            }
            if let Some(key) = entry.metadata.keys().find(|k| is_reserved(k)) {
                return Err(NodeError::invalid_input(format!(
                    "document `{id}`: metadata key `{key}` is set by the knowledge base"
                )));
            }
            let bytes = serde_json::to_vec(&entry.metadata).map_or(usize::MAX, |b| b.len());
            if bytes > MAX_METADATA_BYTES {
                return Err(NodeError::invalid_input(format!(
                    "document `{id}`: metadata is larger than {} KiB",
                    MAX_METADATA_BYTES / 1024
                )));
            }
        }
        Ok(())
    }
}

fn is_reserved(key: &str) -> bool {
    PER_CHUNK_KEYS.contains(&key) || key == PAGE_KEY || key == PAGES_KEY
}

fn inline_document(doc: &NodeDoc, inline: InlineConfig, operation: Operation) -> Result<InlineDocument, ConfigError> {
    if operation == Operation::Upsert && inline.text.is_none() {
        return Err(ConfigError::new(doc, "`document.text` is required for `operation: upsert`").at_field("document"));
    }
    let metadata = match inline.metadata {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(MetadataSpec::Whole(Template::parse(&s))),
        Some(serde_json::Value::Object(fields)) => Some(MetadataSpec::Fields(
            fields
                .into_iter()
                .map(|(key, value)| {
                    let value = match value {
                        serde_json::Value::String(s) => FieldValue::Template(Template::parse(&s)),
                        other => FieldValue::Literal(other),
                    };
                    (key, value)
                })
                .collect(),
        )),
        Some(_) => {
            return Err(ConfigError::new(doc, "`document.metadata` must be an object or a template of one")
                .at_field("document.metadata"));
        }
    };
    Ok(InlineDocument {
        document_id: Template::parse(&inline.document_id),
        text: inline.text.as_deref().map(Template::parse),
        title: inline.title.as_deref().map(Template::parse),
        metadata,
    })
}

/// Text of a resolved value. Secrets and files are never indexed.
fn plain_text(value: &Value, what: &str) -> Result<String, NodeError> {
    match value {
        Value::Secret(_) => Err(NodeError::invalid_input(format!("{what} is a secret, secrets are never indexed"))),
        Value::File(_) => Err(NodeError::invalid_input(format!("{what} is a file, index its text instead"))),
        other => Ok(other.to_text()),
    }
}

/// A template rendered as text, refusing secrets it would mask.
fn render(template: &Template, ctx: &NodeContext, what: &str) -> Result<String, NodeError> {
    for selector in template.selectors() {
        if let Some(value) = ctx.get(selector) {
            check_plain(&value, what)?;
        }
    }
    Ok(template.render(&ctx.pool))
}

/// Refuse secrets and files anywhere in a value.
fn check_plain(value: &Value, what: &str) -> Result<(), NodeError> {
    match value {
        Value::Array(items) => items.iter().try_for_each(|v| check_plain(v, what)),
        Value::Object(map) => map.values().try_for_each(|v| check_plain(v, what)),
        other => plain_text(other, what).map(|_| ()),
    }
}

fn metadata_object(value: &Value, what: &str) -> Result<Metadata, NodeError> {
    check_plain(value, what)?;
    match value {
        Value::Null => Ok(Metadata::new()),
        Value::Object(_) => match value.to_json() {
            serde_json::Value::Object(map) => Ok(map),
            _ => Err(NodeError::invalid_input(format!("{what} must be an object"))),
        },
        _ => Err(NodeError::invalid_input(format!("{what} must be an object"))),
    }
}

fn resolve_inline(inline: &InlineDocument, ctx: &NodeContext) -> Result<Entry, NodeError> {
    let metadata = match &inline.metadata {
        None => Metadata::new(),
        Some(MetadataSpec::Whole(template)) => metadata_object(&template.resolve(&ctx.pool), "`document.metadata`")?,
        Some(MetadataSpec::Fields(fields)) => {
            let mut out = Metadata::new();
            for (key, value) in fields {
                let json = match value {
                    FieldValue::Literal(json) => json.clone(),
                    FieldValue::Template(template) => {
                        let value = template.resolve(&ctx.pool);
                        check_plain(&value, &format!("metadata `{key}`"))?;
                        value.to_json()
                    }
                };
                out.insert(key.clone(), json);
            }
            out
        }
    };
    Ok(Entry {
        document_id: render(&inline.document_id, ctx, "`document.document_id`")?.trim().to_owned(),
        text: inline.text.as_ref().map(|t| render(t, ctx, "`document.text`")).transpose()?,
        title: inline.title.as_ref().map(|t| render(t, ctx, "`document.title`")).transpose()?.unwrap_or_default(),
        metadata,
    })
}

/// Documents from a variable: one object, an array of them, or (for delete)
/// document ids.
fn entries_from_value(value: &Value, operation: Operation) -> Result<Vec<Entry>, NodeError> {
    match value {
        Value::Null => Ok(Vec::new()),
        Value::Array(items) => items.iter().enumerate().map(|(i, item)| entry_from_value(item, operation, i)).collect(),
        single => Ok(vec![entry_from_value(single, operation, 0)?]),
    }
}

fn entry_from_value(value: &Value, operation: Operation, index: usize) -> Result<Entry, NodeError> {
    let at = |what: &str| format!("documents[{index}].{what}");
    match value {
        Value::String(_) | Value::Int(_) if operation == Operation::Delete => {
            Ok(Entry { document_id: value.to_text().trim().to_owned(), ..Entry::default() })
        }
        Value::Object(map) => {
            let mut entry = Entry::default();
            for (key, field) in map.iter() {
                match key.as_str() {
                    "document_id" => match field {
                        Value::String(_) | Value::Int(_) => entry.document_id = field.to_text().trim().to_owned(),
                        _ => return Err(NodeError::invalid_input(format!("{} must be a string", at(key)))),
                    },
                    "text" => entry.text = Some(plain_text(field, &at(key))?),
                    "title" => entry.title = plain_text(field, &at(key))?,
                    "metadata" => entry.metadata = metadata_object(field, &at(key))?,
                    other => {
                        return Err(NodeError::invalid_input(format!(
                            "documents[{index}]: unknown field `{other}` (expected document_id, text, title, metadata)"
                        )));
                    }
                }
            }
            Ok(entry)
        }
        _ => Err(NodeError::invalid_input(format!(
            "documents[{index}] must be an object with document_id and text{}",
            if operation == Operation::Delete { ", or a document id" } else { "" }
        ))),
    }
}

impl Node for KnowledgeIndexNode {
    fn run(&self, ctx: NodeContext) -> BoxFuture<'_, NodeResult> {
        Box::pin(self.execute(ctx))
    }

    fn inputs(&self) -> Vec<Selector> {
        match &self.source {
            Source::Variable(selector) => vec![selector.clone()],
            Source::Inline(inline) => {
                let mut out: Vec<Selector> = inline.document_id.selectors().cloned().collect();
                for template in [&inline.text, &inline.title].into_iter().flatten() {
                    out.extend(template.selectors().cloned());
                }
                match &inline.metadata {
                    Some(MetadataSpec::Whole(template)) => out.extend(template.selectors().cloned()),
                    Some(MetadataSpec::Fields(fields)) => {
                        for (_, value) in fields {
                            if let FieldValue::Template(template) = value {
                                out.extend(template.selectors().cloned());
                            }
                        }
                    }
                    None => {}
                }
                out
            }
        }
    }
}

/// Catalog entry for the node.
pub fn index_descriptor() -> NodeDescriptor {
    let document = serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["document_id"],
        "properties": {
            "document_id": {"type": "string", "description": "Document id (a template). An upsert replaces the document with this id."},
            "text": {"type": "string", "description": "Text to index (a template). Required for upsert."},
            "title": {"type": "string", "description": "Title (a template)."},
            "metadata": {
                "description": "Metadata copied onto every chunk: an object whose string values are templates, or a template of an object.",
                "oneOf": [{"type": "object"}, {"type": "string"}]
            }
        }
    });
    NodeDescriptor::new(INDEX_KIND, "Knowledge Index", NodeCategory::Knowledge)
        .describe("Add, replace or remove documents of a knowledge dataset. Datasets with `scope: user` are written for the run's user.")
        .icon("database")
        .source("graphrt-rag")
        .schema(serde_json::json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["dataset_id"],
            "properties": {
                "dataset_id": {"type": "string", "description": "Dataset to write (a store-backed dataset of the knowledge config)."},
                "operation": {"type": "string", "enum": ["upsert", "delete"], "default": "upsert"},
                "document": document,
                "documents_selector": {
                    "description": "Variable holding a document object or an array of them ({document_id, text, title, metadata}); for delete also document ids. Instead of `document`.",
                    "oneOf": [{"type": "array", "items": {"type": "string"}, "minItems": 2}, {"type": "string"}]
                },
                "max_documents": {"type": "integer", "minimum": 1, "maximum": MAX_DOCUMENTS, "default": DEFAULT_MAX_DOCUMENTS},
                "max_text_chars": {"type": "integer", "minimum": 1, "maximum": MAX_TEXT_CHARS, "default": DEFAULT_MAX_TEXT_CHARS}
            }
        }))
        .output(OutputDescriptor::new("stored", ValueType::Integer).describe("Chunks embedded and stored."))
        .output(
            OutputDescriptor::new("skipped", ValueType::Integer)
                .describe("Chunks already stored with the same text (not embedded again)."),
        )
        .output(
            OutputDescriptor::new("removed", ValueType::Integer)
                .describe("Chunks removed: of older versions (upsert) or of the deleted documents."),
        )
        .output(OutputDescriptor::new("document_ids", ValueType::ArrayString).describe("Ids of the documents written."))
}

/// Register the `knowledge-index` node.
pub(crate) fn register_index(registry: &mut Registry) {
    registry.register_lazily_described(INDEX_KIND, index_descriptor, |doc| {
        let node: Arc<dyn Node> = Arc::new(KnowledgeIndexNode::from_doc(doc)?);
        Ok(node)
    });
}
