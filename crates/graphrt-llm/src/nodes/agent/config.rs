//! Configuration of the `agent` node: the document fields and their parsing.

use graphrt_core::dsl::NodeDoc;
use graphrt_core::node::ConfigError;
use graphrt_core::template::Template;
use serde::Deserialize;
use serde_json::Value as Json;

use crate::nodes::common::{MemoryConfig, ModelConfig, VisionConfig};

/// Upper bound for `max_iterations`.
pub const MAX_ITERATIONS_LIMIT: u32 = 100;

/// Reference to a tool: `"provider/name"` or `{provider, name}`.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum ToolRef {
    Path(String),
    Pair { provider: String, name: String },
}

impl ToolRef {
    pub(super) fn split(&self) -> Option<(String, String)> {
        match self {
            ToolRef::Path(p) => {
                let (provider, name) = p.split_once('/')?;
                if provider.is_empty() || name.is_empty() {
                    return None;
                }
                Some((provider.to_owned(), name.to_owned()))
            }
            ToolRef::Pair { provider, name } if !provider.is_empty() && !name.is_empty() => {
                Some((provider.clone(), name.clone()))
            }
            ToolRef::Pair { .. } => None,
        }
    }
}

fn default_query() -> Template {
    Template::parse("{{#sys.query#}}")
}

fn default_max_iterations() -> u32 {
    10
}

fn default_true() -> bool {
    true
}

fn default_max_tool_output() -> usize {
    32_000
}

fn default_keep_tool_images() -> Option<usize> {
    Some(3)
}

/// `budget` of the `agent` node: what one run of the step may spend on its model turns.
///
/// Checked before every turn after the first: when what is left does not afford another
/// turn like the last one and the answer after it, the step makes one last turn without
/// tools and ends with `stopped_reason: budget`. That answer is kept, so a step passes its
/// own limit by at most one answer. Under `max_cost_micros` a model without a price ends
/// the step the same way after its first turn (its cost is unknown).
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepBudget {
    /// Billable tokens (input and output) of the step's turns.
    #[serde(default)]
    pub max_total_tokens: Option<u64>,
    /// Cost of the step's turns in micro units of the providers file's currency.
    #[serde(default)]
    pub max_cost_micros: Option<u64>,
}

/// Configuration of the `agent` node.
///
/// `#[non_exhaustive]`: it is read from the document (`serde`), never built with a struct
/// literal outside this crate, so a new field of the node is not a breaking change.
#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct AgentConfig {
    pub model: ModelConfig,
    /// System prompt.
    #[serde(default)]
    pub instruction: Option<Template>,
    /// User message (default `{{#sys.query#}}`).
    #[serde(default = "default_query")]
    pub query: Template,
    #[serde(default)]
    pub tools: Vec<ToolRef>,
    /// Maximum model calls. Default 10.
    #[serde(default = "default_max_iterations")]
    pub max_iterations: u32,
    /// Tool calls beyond this number in one turn are rejected with an error result.
    #[serde(default)]
    pub max_tool_calls_per_turn: Option<usize>,
    /// Tool calls in one run of the node, over all its turns: calls past it get an error
    /// result, and once it is reached the next turn answers without tools
    /// (`stopped_reason: max_tool_calls`).
    #[serde(default)]
    pub max_tool_calls: Option<usize>,
    /// This step's own token and cost limit, next to the run's (see [`StepBudget`]).
    #[serde(default)]
    pub budget: Option<StepBudget>,
    #[serde(default = "default_true")]
    pub parallel_tool_calls: bool,
    #[serde(default)]
    pub memory: Option<MemoryConfig>,
    #[serde(default)]
    pub vision: VisionConfig,
    /// Checks what the model is sent for personal data before every turn, the results of the
    /// tools included (see [`crate::nodes::pii_guard`]).
    #[cfg(feature = "pii-guard")]
    #[serde(default)]
    pub pii_guard: crate::nodes::pii_guard::PiiGuard,
    /// Tools that need host approval: `provider/name`, a tool name, or `*` for all.
    #[serde(default)]
    pub require_approval: Vec<String>,
    /// Tools that run without approval although they declare a `send` or `pay`
    /// effect (which waits for approval otherwise): the same patterns as
    /// `require_approval`. A tool in both lists waits.
    #[serde(default)]
    pub auto_approve: Vec<String>,
    /// Effects that wait for a person besides `send` and `pay` (which always do): `[write]`
    /// makes a tool that changes data wait too. `auto_approve` lets such a tool run, as it
    /// does a `send` or `pay` tool.
    #[serde(default)]
    pub ask_before_effects: Vec<graphrt_core::tool::ToolEffect>,
    /// Tool results longer than this (in characters) are truncated. Default 32 000.
    #[serde(default = "default_max_tool_output")]
    pub max_tool_output_chars: usize,
    /// Keep the images of only the last N image-bearing tool results in the
    /// conversation (older ones become a text placeholder). Default 3, since
    /// images are resent on every turn; `null` keeps every image.
    #[serde(default = "default_keep_tool_images")]
    pub keep_tool_images: Option<usize>,
    /// Stream the text of turns that may still call tools as it is generated
    /// (see the module docs). Default `true`; `false` buffers those turns.
    #[serde(default = "default_true")]
    pub stream_tool_turns: bool,
    /// Per provider, named values sent with every call to that provider's tools
    /// (`{provider: {name: template}}`), outside the arguments. See the module docs.
    /// Kept as raw JSON (parsed by [`AgentNode::from_doc`]) so no extra serde
    /// code is generated for a rarely used field.
    #[serde(default)]
    pub tool_context: serde_json::Map<String, Json>,
    /// Installed skills this agent may load (see the module docs). Needs the
    /// cargo feature `skills` and a `graphrt_core::skill::Skills` service.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Read approved lessons into the system prompt: `{agent, user}` (see the
    /// module docs). Needs the cargo feature `learning` and a
    /// `graphrt_core::learning::Lessons` service. Kept as raw JSON, like
    /// `tool_context`, so builds without the feature carry no code for it.
    #[serde(default)]
    pub learning: Option<Json>,
    /// What happens when the conversation outgrows the model's context
    /// window: `auto` (the default), `summarize`, `off` or a mapping (see
    /// [`crate::context`]). Needs the cargo feature `context`. Kept as raw
    /// JSON, like `learning`.
    #[serde(default)]
    pub context_window: Option<Json>,
    /// Notes the agent saves and finds again in later runs: `auto`, `off` or
    /// `{agent, user, recall, write}` (see `crate::memory`). Needs the cargo
    /// feature `memory` and a `graphrt_core::memory::Memories` service. Kept as
    /// raw JSON, like `learning`.
    #[serde(default)]
    pub long_term_memory: Option<Json>,
    /// Workflows the model may start as child runs: `[{workflow, description,
    /// handoff?}]` (see `crate::subagents`). Needs the cargo feature
    /// `subagents` and a host that links the workflows. Raw JSON, like `learning`.
    #[serde(default)]
    pub subagents: Option<Json>,
    /// Child runs at the same time (default 4).
    #[serde(default)]
    pub max_parallel_subagents: Option<usize>,
    /// Child runs in one run of this node (default 16).
    #[serde(default)]
    pub max_subagent_calls: Option<usize>,
    /// Tools called again when an attempt was cut while they ran (a retry, a
    /// resumed preempt): `provider/name`, the name the model sees, `provider/*`
    /// or `*`. The recall of the agent's own memory and the skill tools are
    /// always. Any other cut call is not repeated.
    #[serde(default)]
    pub retry_safe_tools: Vec<String>,
}

impl AgentConfig {
    /// An `agent` step for `model` with every other field at the value a document that sets
    /// only `model` gets. Change the public fields afterwards (the struct is
    /// `#[non_exhaustive]`, so it has no literal outside this crate).
    ///
    /// ```
    /// use graphrt_llm::nodes::agent::AgentConfig;
    /// use graphrt_llm::nodes::common::ModelConfig;
    ///
    /// let model: ModelConfig = serde_json::from_value(serde_json::json!({"provider": "openai", "name": "gpt-4o-mini"})).unwrap();
    /// let mut config = AgentConfig::new(model);
    /// config.max_tool_calls = Some(24);
    /// assert_eq!(config.max_iterations, 10);
    /// ```
    pub fn new(model: ModelConfig) -> Self {
        Self {
            model,
            instruction: None,
            query: default_query(),
            tools: Vec::new(),
            max_iterations: default_max_iterations(),
            max_tool_calls_per_turn: None,
            max_tool_calls: None,
            budget: None,
            parallel_tool_calls: default_true(),
            memory: None,
            vision: VisionConfig::default(),
            #[cfg(feature = "pii-guard")]
            pii_guard: crate::nodes::pii_guard::PiiGuard::default(),
            require_approval: Vec::new(),
            auto_approve: Vec::new(),
            ask_before_effects: Vec::new(),
            max_tool_output_chars: default_max_tool_output(),
            keep_tool_images: default_keep_tool_images(),
            stream_tool_turns: default_true(),
            tool_context: serde_json::Map::new(),
            skills: Vec::new(),
            learning: None,
            context_window: None,
            long_term_memory: None,
            subagents: None,
            max_parallel_subagents: None,
            max_subagent_calls: None,
            retry_safe_tools: Vec::new(),
        }
    }
}

/// `learning` of the `agent` node: whose lessons a run reads.
#[cfg(feature = "learning")]
#[derive(Clone, Debug)]
pub(super) struct Learning {
    /// The agent the lessons belong to.
    pub(super) agent: String,
    /// The user the run is for (a template, for example `{{#sys.user_id#}}`).
    /// Lessons of that user are added to the lessons of the agent as a whole.
    /// Without it, or when it renders empty, only the agent's lessons are read.
    pub(super) user: Option<Template>,
}

/// Parse `learning`: `{agent: <name>, user?: <template>}`. Any other key is an
/// error, so a misspelled `user` cannot silently widen what a run reads.
#[cfg(feature = "learning")]
pub(super) fn parse_learning(doc: &NodeDoc, raw: Option<&Json>) -> Result<Option<Learning>, ConfigError> {
    let Some(raw) = raw.filter(|raw| !raw.is_null()) else { return Ok(None) };
    let invalid = |why: &str| ConfigError::new(doc, format!("learning: {why}"));
    let fields = raw.as_object().ok_or_else(|| invalid("expected `{agent, user}`"))?;
    if let Some(unknown) = fields.keys().find(|key| !matches!(key.as_str(), "agent" | "user")) {
        return Err(invalid(&format!("unknown field `{unknown}`")));
    }
    let agent = fields.get("agent").and_then(Json::as_str).filter(|agent| !agent.is_empty());
    let agent = agent.ok_or_else(|| invalid("`agent` must be the name of the agent the lessons belong to"))?;
    let user = match fields.get("user") {
        None | Some(Json::Null) => None,
        Some(Json::String(template)) => Some(Template::parse(template)),
        Some(_) => return Err(invalid("`user` must be a template string")),
    };
    Ok(Some(Learning { agent: agent.to_owned(), user }))
}

/// Whether `context_window` asks for the guard, which this build does not have.
#[cfg(not(feature = "context"))]
pub(crate) fn asks_for_context_guard(raw: Option<&Json>) -> bool {
    !matches!(raw, None | Some(Json::Null | Json::Bool(false))) && raw.and_then(Json::as_str) != Some("off")
}

/// One provider's `tool_context`: provider name and `(name, template)` pairs.
pub(super) type ProviderContext = (String, Vec<(String, Template)>);

/// Parse `tool_context`: every provider must appear in `tools`, every value
/// must be a non-empty name mapped to a template string.
pub(super) fn parse_tool_context(
    doc: &NodeDoc,
    raw: &serde_json::Map<String, Json>,
    refs: &[(String, String)],
) -> Result<Vec<ProviderContext>, ConfigError> {
    let mut parsed = Vec::with_capacity(raw.len());
    for (provider, values) in raw {
        if !refs.iter().any(|(p, _)| p == provider) {
            return Err(ConfigError::new(
                doc,
                format!("tool_context provider `{provider}` is not used by any entry of `tools`"),
            ));
        }
        let Json::Object(values) = values else {
            return Err(ConfigError::new(doc, format!("tool_context `{provider}` must map names to templates")));
        };
        let mut templates = Vec::with_capacity(values.len());
        for (name, value) in values {
            let (false, Json::String(text)) = (name.is_empty(), value) else {
                return Err(ConfigError::new(
                    doc,
                    format!("tool_context `{provider}.{name}` must be a non-empty name with a template string"),
                ));
            };
            templates.push((name.clone(), Template::parse(text)));
        }
        parsed.push((provider.clone(), templates));
    }
    Ok(parsed)
}
