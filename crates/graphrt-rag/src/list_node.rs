//! The `knowledge-list` node: page through the documents of a knowledge
//! dataset, or read one document, without a search query.
//!
//! ```yaml
//! - id: wardrobe
//!   type: knowledge-list
//!   dataset_id: wardrobe
//!   limit: 20
//!   after: "{{#start.cursor#}}"          # `next` of the previous page
//!   metadata_filtering_conditions:
//!     conditions:
//!       - { name: category, comparison_operator: is, value: "{{#start.category#}}" }
//! ```
//!
//! With `document_id` the node reads that one document instead. Documents of
//! a `scope: user` dataset are listed for the run's user only, and a run
//! without a user is refused, as `knowledge-retrieval` and `knowledge-index` do.
//! Disabled documents are left out. A document's text is put back together
//! from its chunks.

use std::sync::Arc;

use futures::future::BoxFuture;
use graphrt_core::catalog::{NodeCategory, NodeDescriptor, OutputDescriptor};
use graphrt_core::dsl::NodeDoc;
use graphrt_core::node::{ConfigError, Node, NodeContext, NodeError, NodeOutput, NodeResult, Registry, parse_config};
use graphrt_core::template::Template;
use graphrt_core::{Selector, Value, ValueType};
use serde::Deserialize;

use crate::filter::MetadataFilter;
use crate::ingest::{CHAR_END_KEY, CHAR_START_KEY};
use crate::kb::KnowledgeBase;
use crate::pages::{PAGE_KEY, PAGES_KEY};
use crate::run_user::run_user;
use crate::types::{DocumentSummary, Metadata, PER_CHUNK_KEYS, StoredChunk, is_disabled};

/// Node kind.
pub const LIST_KIND: &str = "knowledge-list";

/// Default and largest number of documents in one page.
const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 100;
/// Default and largest text of one listed document, in characters.
const DEFAULT_MAX_TEXT_CHARS: usize = 20_000;
const MAX_TEXT_CHARS: usize = 1_000_000;
/// Documents read from the store per request while a filter is applied.
const SCAN_PAGE: usize = 200;
/// Most documents one execution reads to fill a filtered page. When it is
/// reached the page ends early and `next` continues the scan.
const MAX_SCANNED: usize = 2000;

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
enum LimitConfig {
    Fixed(usize),
    Template(String),
}

#[derive(Clone, Debug, Deserialize)]
struct Config {
    dataset_id: String,
    #[serde(default)]
    document_id: Option<String>,
    #[serde(default)]
    limit: Option<LimitConfig>,
    #[serde(default)]
    after: Option<String>,
    #[serde(default)]
    metadata_filtering_conditions: Option<MetadataFilter>,
    #[serde(default = "default_true")]
    include_text: bool,
    #[serde(default)]
    max_text_chars: Option<usize>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug)]
enum Limit {
    Fixed(usize),
    Template(Template),
}

#[derive(Clone, Debug)]
enum Mode {
    /// One document by id.
    Get(Template),
    /// A page of documents.
    List { limit: Limit, after: Option<Template> },
}

/// Lists the documents of a knowledge dataset, or reads one.
///
/// Outputs `documents` (`{document_id, title, text, metadata}` objects),
/// `next` (the cursor of the next page, `null` at the end) and `document`
/// (the document read by `document_id`, `null` when it does not exist).
#[derive(Debug)]
pub struct KnowledgeListNode {
    dataset: String,
    mode: Mode,
    filter: Option<MetadataFilter>,
    include_text: bool,
    max_text_chars: usize,
}

impl KnowledgeListNode {
    /// Build from a node document.
    pub fn from_doc(doc: &NodeDoc) -> Result<Self, ConfigError> {
        let config: Config = parse_config(doc)?;
        if config.dataset_id.trim().is_empty() {
            return Err(ConfigError::new(doc, "`dataset_id` must name a dataset").at_field("dataset_id"));
        }
        let mode = match config.document_id {
            Some(id) => {
                if config.limit.is_some() || config.after.is_some() {
                    return Err(ConfigError::new(
                        doc,
                        "`limit` and `after` page a listing: leave them out with `document_id`",
                    ));
                }
                Mode::Get(Template::parse(&id))
            }
            None => {
                let limit = match config.limit {
                    None => Limit::Fixed(DEFAULT_LIMIT),
                    Some(LimitConfig::Fixed(n)) => Limit::Fixed(
                        check_limit(n).map_err(|message| ConfigError::new(doc, message).at_field("limit"))?,
                    ),
                    Some(LimitConfig::Template(text)) => {
                        let template = Template::parse(&text);
                        if template.is_static() {
                            let n = text.trim().parse::<usize>().map_err(|_| {
                                ConfigError::new(doc, "`limit` must be a number or a template").at_field("limit")
                            })?;
                            Limit::Fixed(
                                check_limit(n).map_err(|message| ConfigError::new(doc, message).at_field("limit"))?,
                            )
                        } else {
                            Limit::Template(template)
                        }
                    }
                };
                Mode::List { limit, after: config.after.as_deref().map(Template::parse) }
            }
        };
        let filter = config.metadata_filtering_conditions.filter(|f| !f.is_empty());
        if let Some(f) = &filter {
            f.validate().map_err(|e| ConfigError::new(doc, e.to_string()).at_field("metadata_filtering_conditions"))?;
        }
        let max_text_chars = match config.max_text_chars {
            None => DEFAULT_MAX_TEXT_CHARS,
            Some(n) if (1..=MAX_TEXT_CHARS).contains(&n) => n,
            Some(_) => {
                return Err(ConfigError::new(doc, format!("`max_text_chars` must be between 1 and {MAX_TEXT_CHARS}"))
                    .at_field("max_text_chars"));
            }
        };
        Ok(Self { dataset: config.dataset_id, mode, filter, include_text: config.include_text, max_text_chars })
    }

    /// The filter with `{{#...#}}` templates of string values resolved.
    fn resolved_filter(&self, ctx: &NodeContext) -> Option<MetadataFilter> {
        let mut filter = self.filter.clone()?;
        for condition in &mut filter.conditions {
            if let serde_json::Value::String(s) = &condition.value {
                let template = Template::parse(s);
                if !template.is_static() {
                    condition.value = serde_json::Value::String(template.render(&ctx.pool));
                }
            }
        }
        Some(filter)
    }

    async fn execute(&self, ctx: NodeContext) -> NodeResult {
        let kb = ctx.require_service::<KnowledgeBase>("knowledge base")?;
        if !kb.contains(&self.dataset) {
            return Err(NodeError::fatal("invalid_input", format!("unknown dataset `{}`", self.dataset)));
        }
        // A `user` dataset lists the run's user's documents only, and refuses a
        // run without a user (see `KnowledgeBase::list_documents_as`).
        let user = if kb.is_user_scoped(&self.dataset) { run_user(&ctx)? } else { None };
        let filter = self.resolved_filter(&ctx);
        let output = match &self.mode {
            Mode::Get(id) => {
                let id = id.render(&ctx.pool).trim().to_owned();
                if id.is_empty() {
                    return Err(NodeError::invalid_input("`document_id` resolved to an empty id".to_owned()));
                }
                let document = self.get(kb, &id, user.as_deref(), filter.as_ref()).await?;
                let documents = document.iter().cloned().collect::<Vec<_>>();
                NodeOutput::new()
                    .with("documents", Value::array(documents))
                    .with("document", document.unwrap_or(Value::Null))
                    .with("next", Value::Null)
            }
            Mode::List { limit, after } => {
                let limit = resolve_limit(limit, &ctx)?;
                let after = after.as_ref().map(|t| t.render(&ctx.pool).trim().to_owned()).filter(|a| !a.is_empty());
                let (documents, next) = self.list(kb, limit, after, user.as_deref(), filter.as_ref()).await?;
                NodeOutput::new()
                    .with("documents", Value::array(documents))
                    .with("document", Value::Null)
                    .with("next", next.map_or(Value::Null, Value::from))
            }
        };
        Ok(output.meta("dataset", self.dataset.as_str()).into())
    }

    /// One document, `None` when it does not exist, is disabled or fails the filter.
    async fn get(
        &self,
        kb: &KnowledgeBase,
        id: &str,
        user: Option<&str>,
        filter: Option<&MetadataFilter>,
    ) -> Result<Option<Value>, NodeError> {
        let chunks = kb.document_chunks_as(&self.dataset, id, user).await.map_err(NodeError::from)?;
        let Some(first) = chunks.first() else { return Ok(None) };
        let metadata = document_metadata(&first.metadata);
        if is_disabled(&first.metadata) || filter.is_some_and(|f| !f.matches(&metadata)) {
            return Ok(None);
        }
        let text = self.include_text.then(|| document_text(&chunks));
        Ok(Some(self.document_value(id, &first.title, text, metadata)))
    }

    /// Up to `limit` documents after `after`, and the cursor of the next page.
    async fn list(
        &self,
        kb: &KnowledgeBase,
        limit: usize,
        after: Option<String>,
        user: Option<&str>,
        filter: Option<&MetadataFilter>,
    ) -> Result<(Vec<Value>, Option<String>), NodeError> {
        // Without a filter every enabled document counts, so pages hardly need
        // more than the limit (disabled documents are skipped).
        let page_size = if filter.is_some() { SCAN_PAGE } else { limit.saturating_add(1) };
        let mut picked: Vec<DocumentSummary> = Vec::with_capacity(limit);
        let mut cursor = after;
        let mut scanned = 0usize;
        // Once the page is full the scan goes on until one more document
        // would be listed, so `next` is null exactly when nothing follows.
        let mut full_at: Option<String> = None;
        let next = 'scan: loop {
            let page = kb
                .list_documents_as(&self.dataset, page_size, cursor.as_deref(), user)
                .await
                .map_err(NodeError::from)?;
            let exhausted = page.len() < page_size;
            for summary in page {
                scanned += 1;
                cursor = Some(summary.document_id.clone());
                if !summary.enabled || filter.is_some_and(|f| !f.matches(&summary.metadata)) {
                    continue;
                }
                if full_at.is_some() {
                    break 'scan full_at;
                }
                picked.push(summary);
                if picked.len() == limit {
                    full_at.clone_from(&cursor);
                }
            }
            if exhausted {
                break None;
            }
            if scanned >= MAX_SCANNED {
                // Bounded work per execution: the next page continues the scan.
                break full_at.or(cursor);
            }
        };
        let mut documents = Vec::with_capacity(picked.len());
        for summary in picked {
            let text = if self.include_text {
                let chunks =
                    kb.document_chunks_as(&self.dataset, &summary.document_id, user).await.map_err(NodeError::from)?;
                Some(document_text(&chunks))
            } else {
                None
            };
            let metadata = document_metadata(&summary.metadata);
            documents.push(self.document_value(&summary.document_id, &summary.title, text, metadata));
        }
        Ok((documents, next))
    }

    fn document_value(&self, id: &str, title: &str, text: Option<String>, metadata: Metadata) -> Value {
        let mut fields = vec![("document_id", Value::from(id)), ("title", Value::from(title))];
        if let Some(text) = text {
            let (text, truncated) = truncate_chars(text, self.max_text_chars);
            fields.push(("text", Value::from(text)));
            if truncated {
                fields.push(("truncated", Value::Bool(true)));
            }
        }
        // Metadata comes from the store: never let it forge file values.
        fields.push(("metadata", Value::from_json(serde_json::Value::Object(metadata))));
        Value::object(fields)
    }
}

fn check_limit(n: usize) -> Result<usize, String> {
    if (1..=MAX_LIMIT).contains(&n) { Ok(n) } else { Err(format!("`limit` must be between 1 and {MAX_LIMIT}")) }
}

/// The limit of this execution. A template that renders empty means the default.
fn resolve_limit(limit: &Limit, ctx: &NodeContext) -> Result<usize, NodeError> {
    match limit {
        Limit::Fixed(n) => Ok(*n),
        Limit::Template(template) => {
            let text = template.render(&ctx.pool);
            let text = text.trim();
            if text.is_empty() {
                return Ok(DEFAULT_LIMIT);
            }
            let n = text
                .parse::<usize>()
                .map_err(|_| NodeError::invalid_input(format!("`limit` resolved to `{text}`, not a number")))?;
            check_limit(n).map_err(NodeError::invalid_input)
        }
    }
}

/// A document's metadata without the keys the knowledge base keeps per chunk.
fn document_metadata(chunk_metadata: &Metadata) -> Metadata {
    let mut metadata = chunk_metadata.clone();
    for key in PER_CHUNK_KEYS.into_iter().chain([PAGE_KEY, PAGES_KEY]) {
        metadata.remove(key);
    }
    metadata
}

/// A document's text put back together from its chunks (in chunk order).
///
/// A chunk can start with the end of the one before it (overlap): only its own
/// text, the span `char_start..char_end` records, is kept. The whitespace the
/// chunker cut between two chunks is not stored, so one space stands for a
/// gap of one character and a blank line for a longer one.
fn document_text(chunks: &[StoredChunk]) -> String {
    let offset = |chunk: &StoredChunk, key: &str| {
        chunk.metadata.get(key).and_then(serde_json::Value::as_u64).and_then(|n| usize::try_from(n).ok())
    };
    let mut text = String::new();
    let mut previous_end: Option<usize> = None;
    for chunk in chunks {
        let span = offset(chunk, CHAR_START_KEY).zip(offset(chunk, CHAR_END_KEY));
        let own = match span {
            Some((start, end)) if end >= start => {
                let total = chunk.text.chars().count();
                let own_chars = (end - start).min(total);
                chunk.text.chars().skip(total - own_chars).collect::<String>()
            }
            _ => chunk.text.clone(),
        };
        if !text.is_empty() {
            let gap = match (previous_end, span) {
                (Some(previous), Some((start, _))) => start.saturating_sub(previous),
                _ => 2,
            };
            text.push_str(match gap {
                0 => "",
                1 => " ",
                _ => "\n\n",
            });
        }
        text.push_str(own.trim());
        previous_end = span.map(|(_, end)| end);
    }
    text
}

/// `text` cut to `max` characters, and whether it was cut.
fn truncate_chars(text: String, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((byte, _)) => (text.get(..byte).unwrap_or_default().to_owned(), true),
        None => (text, false),
    }
}

impl Node for KnowledgeListNode {
    fn run(&self, ctx: NodeContext) -> BoxFuture<'_, NodeResult> {
        Box::pin(self.execute(ctx))
    }

    fn inputs(&self) -> Vec<Selector> {
        let mut out: Vec<Selector> = Vec::new();
        match &self.mode {
            Mode::Get(id) => out.extend(id.selectors().cloned()),
            Mode::List { limit, after } => {
                if let Limit::Template(template) = limit {
                    out.extend(template.selectors().cloned());
                }
                if let Some(after) = after {
                    out.extend(after.selectors().cloned());
                }
            }
        }
        if let Some(filter) = &self.filter {
            for condition in &filter.conditions {
                if let serde_json::Value::String(s) = &condition.value {
                    out.extend(Template::parse(s).selectors().cloned());
                }
            }
        }
        out
    }
}

/// Catalog entry for the node.
pub fn list_descriptor() -> NodeDescriptor {
    NodeDescriptor::new(LIST_KIND, "Knowledge List", NodeCategory::Knowledge)
        .describe("List the documents of a knowledge dataset page by page (optionally filtered by metadata), or read one by id. Datasets with `scope: user` list the run's user's documents only.")
        .icon("database")
        .source("graphrt-rag")
        .schema(serde_json::json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["dataset_id"],
            "properties": {
                "dataset_id": {"type": "string", "description": "Dataset to list (a store-backed dataset of the knowledge config)."},
                "document_id": {"type": "string", "description": "Read this one document instead of a page (a template)."},
                "limit": {
                    "description": "Documents per page (a number or a template of one).",
                    "oneOf": [{"type": "integer", "minimum": 1, "maximum": MAX_LIMIT}, {"type": "string"}],
                    "default": DEFAULT_LIMIT
                },
                "after": {"type": "string", "description": "Cursor: the `next` output of the previous page (a template). Empty starts at the first document."},
                "metadata_filtering_conditions": {
                    "type": "object",
                    "description": "Only documents whose metadata matches. String values are templates.",
                    "properties": {
                        "logical_operator": {"type": "string", "enum": ["and", "or"]},
                        "conditions": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "required": ["name", "comparison_operator"],
                                "properties": {
                                    "name": {"type": "string"},
                                    "comparison_operator": {"type": "string"},
                                    "value": {}
                                }
                            }
                        }
                    }
                },
                "include_text": {"type": "boolean", "default": true, "description": "Put each document's text back together from its chunks."},
                "max_text_chars": {"type": "integer", "minimum": 1, "maximum": MAX_TEXT_CHARS, "default": DEFAULT_MAX_TEXT_CHARS, "description": "Longest text of one document; a longer one is cut and marked `truncated: true`."}
            }
        }))
        .output(
            OutputDescriptor::new("documents", ValueType::ArrayObject)
                .describe("Documents of the page in document id order: {document_id, title, text, metadata}."),
        )
        .output(
            OutputDescriptor::new("next", ValueType::String)
                .describe("Cursor of the next page (pass it as `after`), null when the listing is complete."),
        )
        .output(
            OutputDescriptor::new("document", ValueType::Object)
                .describe("With `document_id`: the document, null when it does not exist."),
        )
}

/// Register the `knowledge-list` node.
pub(crate) fn register_list(registry: &mut Registry) {
    registry.register_lazily_described(LIST_KIND, list_descriptor, |doc| {
        let node: Arc<dyn Node> = Arc::new(KnowledgeListNode::from_doc(doc)?);
        Ok(node)
    });
}
