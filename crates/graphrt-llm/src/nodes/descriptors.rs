//! Catalog descriptors for the model-backed nodes.

use graphrt_core::ValueType;
use graphrt_core::catalog::schema::{model, nested, object, selector, template};
use graphrt_core::catalog::{Handles, NodeCategory, NodeDescriptor, OutputDescriptor};
use serde_json::{Value as Json, json};

const SOURCE: &str = "graphrt-llm";

fn base(kind: &str, title: &str, icon: &str) -> NodeDescriptor {
    NodeDescriptor::new(kind, title, NodeCategory::Model).icon(icon).source(SOURCE)
}

fn prompt_message() -> Json {
    nested(
        json!({
            "role": { "type": "string", "enum": ["system", "user", "assistant"], "default": "user" },
            "text": template("Message template; `{{#context#}}` inserts the retrieved context"),
            "file": { "type": "string", "description": "Read the message template from this text file instead of `text`, relative to the workflow file, when the workflow is loaded" },
            "required": { "type": "boolean", "default": true, "description": "With `file`: a missing or empty file is an error" },
            "strip_comments": { "type": "boolean", "default": true, "description": "With `file`: take out `<!-- ... -->` comments" }
        }),
        &[],
    )
}

fn memory() -> Json {
    nested(
        json!({
            "window": nested(json!({ "enabled": { "type": "boolean" }, "size": { "type": "integer", "minimum": 0 } }), &[]),
            "variable_selector": selector(),
            "query_prompt_template": template("Template for the current user turn")
        }),
        &[],
    )
}

fn vision() -> Json {
    let detail = json!({ "type": "string", "enum": ["low", "high", "auto"] });
    nested(
        json!({
            "enabled": { "type": "boolean", "default": false },
            "variable_selector": selector(),
            "detail": detail,
            "configs": nested(json!({ "variable_selector": selector(), "detail": detail }), &[])
        }),
        &[],
    )
}

fn usage_output() -> OutputDescriptor {
    OutputDescriptor::new("usage", ValueType::Object).describe("{prompt_tokens, completion_tokens, total_tokens}")
}

pub(crate) fn llm() -> NodeDescriptor {
    let descriptor = llm_base();
    // Builds without revisions leave the key out of the schema: a document that sets it
    // is told the key is unknown.
    #[cfg(feature = "revise")]
    let descriptor = with_revise(descriptor);
    #[cfg(feature = "pii-guard")]
    let descriptor = with_pii_guard(descriptor);
    descriptor
}

/// `pii_guard` in the schema of a node that calls a model (builds without the feature call the key unknown).
#[cfg(feature = "pii-guard")]
fn with_pii_guard(mut descriptor: NodeDescriptor) -> NodeDescriptor {
    if let Some(properties) = descriptor.config_schema.get_mut("properties").and_then(Json::as_object_mut) {
        properties.insert(
            "pii_guard".into(),
            json!({
                "description": "Checks what the model is sent for personal data (email, phone, NIK, NPWP, card, bank account) before the call (an agent: before every turn, the results of its tools included): `block` fails the node with `pii_detected` (types, counts and places, never values), `warn` runs it and lists the findings in the warnings. Masked tokens such as [EMAIL_1] are not personal data. Default `off`, or the `pii_guard` of the document",
                "enum": ["off", "warn", "block"]
            }),
        );
    }
    descriptor
}

/// `revise` in the schema of the `llm` node, and its outputs.
#[cfg(feature = "revise")]
fn with_revise(mut descriptor: NodeDescriptor) -> NodeDescriptor {
    if let Some(properties) = descriptor.config_schema.get_mut("properties").and_then(Json::as_object_mut) {
        properties.insert("revise".into(), revise());
    }
    descriptor
        .output(
            OutputDescriptor::new("revisions", ValueType::Integer)
                .describe("With `revise`: how many times the model was asked again"),
        )
        .output(
            OutputDescriptor::new("issues", ValueType::ArrayObject)
                .describe("With `revise`: the issues the last answer still has, `[{field, rule, message, found?}]`"),
        )
}

fn llm_base() -> NodeDescriptor {
    base("llm", "LLM", "brain")
        .describe(
            "Calls a chat model with a prompt template, optional retrieved context, image inputs, \
             conversation memory and structured (JSON Schema) output. Streams `text` and `reasoning`.",
        )
        .schema(object(
            with_context_window(json!({
                "model": model(),
                "prompt_template": {
                    "oneOf": [ { "type": "array", "items": prompt_message() }, prompt_message() ]
                },
                "context": nested(json!({ "enabled": { "type": "boolean" }, "variable_selector": selector() }), &[]),
                "vision": vision(),
                "memory": memory(),
                "structured_output": nested(json!({ "enabled": { "type": "boolean" }, "schema": { "type": "object" } }), &[]),
                "structured_output_enabled": { "type": "boolean" },
                "structured_output_switch_on": { "type": "boolean" },
                "reasoning_format": { "type": "string", "enum": ["tagged", "separated"], "default": "tagged" },
                "grounding": nested(
                    json!({
                        "facts": { "type": "array", "items": selector() },
                        "customer": { "type": "array", "items": selector() },
                        "fallback": { "type": "string" },
                        "confirm": { "type": "string", "enum": ["off", "model"], "default": "off" },
                        "check": { "type": "string", "enum": ["sentences", "numbers"], "default": "sentences", "description": "`sentences`: a chat answer, sentence by sentence. `numbers`: every number of the text, or of every string of the structured output, must be one of the facts" },
                        "numbers": nested(
                            json!({
                                "tolerance": { "type": "string", "enum": ["rounding", "exact"], "default": "rounding" },
                                "ratios_as_percent": { "type": "boolean", "default": false }
                            }),
                            &[]
                        ),
                        "attribution": attribution(),
                        "cite": nested(
                            json!({
                                "facts": selector(),
                                "allow": { "type": "array", "items": { "type": "string" }, "description": "Figures, as written, that need no source (a year)" }
                            }),
                            &["facts"]
                        ),
                        "on_fail": { "type": "string", "enum": ["fallback", "output", "error"], "default": "fallback", "description": "`fallback`: send the fallback instead. `output`: keep the answer and report the unsupported numbers (`check: numbers`). `error`: fail the node with them (`check: numbers`)" }
                    }),
                    &[]
                )
            })),
            &["model"],
        ))
        .output(OutputDescriptor::new("text", ValueType::String).streaming())
        .output(OutputDescriptor::new("reasoning", ValueType::String).streaming().describe("Reasoning, when the model emits it"))
        .output(usage_output())
        .output(OutputDescriptor::new("finish_reason", ValueType::String))
        .output(OutputDescriptor::new("structured_output", ValueType::Object).describe("Parsed JSON when structured output is enabled"))
        .output(OutputDescriptor::new("grounded", ValueType::Boolean).describe("With `grounding`: false when nothing the facts hold was left and `text` is the fallback"))
        .output(OutputDescriptor::new("unknown", ValueType::Boolean).describe("With `grounding`: the answer says it does not know something the customer asked"))
        .output(OutputDescriptor::new("draft", ValueType::String).describe("With `grounding`: the answer as the model wrote it"))
        .output(OutputDescriptor::new("cited", ValueType::ArrayString).describe("With `grounding.cite`: the ids of the facts the answer cites"))
        .output(OutputDescriptor::new("sources", ValueType::String).describe("With `grounding.cite`: one line per cited fact, its value and where it came from"))
        .output(OutputDescriptor::new("unsupported", ValueType::ArrayObject).describe("With `grounding`: the sentences left out, `[{sentence, reason}]`, or with `check: numbers` the numbers, `[{field, number, sentence, reason}]` (`named` and `owners` for `reason: attribution`)"))
        .output(OutputDescriptor::new("confirmed", ValueType::ArrayString).describe("With `grounding` and `confirm: model`: the sentences the model confirmed"))
        .output(OutputDescriptor::new("check_usage", ValueType::Object).describe("With `grounding` and `confirm: model`: the tokens of the confirming call"))
}

/// The schema of `revise`.
#[cfg(feature = "revise")]
fn revise() -> Json {
    json!({
        "type": "object",
        "description": "Ask the model again while the answer has issues: numbers the `grounding` (`check: numbers`) does not find, an unreadable structured output, and the `checks`",
        "properties": {
            "max_rounds": { "type": "integer", "minimum": 1, "maximum": 5, "default": 1 },
            "checks": {
                "type": "object",
                "description": "The rules of the `text-check` node",
                "properties": graphrt_core::text_check::rules_schema(),
                "additionalProperties": false
            },
            "message": {
                "type": "object",
                "description": "Said before the issues: `text`, or a `file` relative to the workflow",
                "properties": {
                    "text": { "type": "string" },
                    "file": { "type": "string" },
                    "required": { "type": "boolean" },
                    "strip_comments": { "type": "boolean" }
                },
                "additionalProperties": false
            }
        },
        "additionalProperties": false
    })
}

/// Builds without the attribution check accept the key, and the node refuses it.
#[cfg(not(feature = "grounding-attribution"))]
fn attribution() -> Json {
    json!({ "description": "Needs a build with the `grounding-attribution` feature." })
}

/// The schema of `grounding.attribution`.
#[cfg(feature = "grounding-attribution")]
fn attribution() -> Json {
    nested(
        json!({
            "entities": {
                "type": "array",
                "description": "Values holding the entities and their facts: a list of records labelled `entity` (with optional `aliases` and `group`), an object of facts per label, or `{from, label}` for records labelled by another field",
                "items": {
                    "oneOf": [
                        selector(),
                        nested(json!({ "from": selector(), "label": { "type": "string", "default": "entity" } }), &["from"])
                    ]
                }
            },
            "groups": { "type": "array", "items": { "type": "string" }, "description": "Group words that name no entity of their own" },
            "scopes": {
                "description": "The entity each field is about, for sentences that name none: field patterns (`stores[*].note`) to label templates, or a selector of such an object",
                "oneOf": [ selector(), { "type": "object", "additionalProperties": { "type": "string" } } ]
            },
            "link_words": { "type": "array", "items": { "type": "string" }, "default": ["in", "for", "di", "pada", "untuk"], "description": "Words that give the figure before them to the entity right after them (`938 followers in X`); [] turns it off" },
            "skip": nested(json!({
                "integers_up_to": { "type": "integer", "minimum": 0, "default": 10 },
                "entity_numbers": { "type": "boolean", "default": true, "description": "Skip a number written as part of an entity's name (`Store 12` for `Store 12 Downtown`)" }
            }), &[])
        }),
        &["entities"],
    )
}

/// `properties` with the `context_window` setting of the `llm` and `agent`
/// nodes (see `crate::context`).
fn with_context_window(mut properties: Json) -> Json {
    if let Some(fields) = properties.as_object_mut() {
        fields.insert("context_window".to_owned(), context_window());
    }
    properties
}

/// Builds without the guard accept the key, so that a document can say `off`
/// everywhere. The node refuses any other value when it is built.
#[cfg(not(feature = "context"))]
fn context_window() -> Json {
    json!({ "description": "Needs a build with the context guard, unless it is `off`." })
}

/// The schema of `context_window`.
#[cfg(feature = "context")]
fn context_window() -> Json {
    json!({
        "description": "What happens when the conversation outgrows the model's context window. `auto` (the \
                        default) trims it when the provider refuses a request for its size, or when `max_tokens` \
                        is passed, and sends the request again. `summarize` also keeps a rolling summary of what \
                        was removed. `off` trims nothing.",
        "oneOf": [
            { "type": "string", "enum": ["auto", "summarize", "off"] },
            { "type": "boolean" },
            nested(
                json!({
                    "max_tokens": { "type": "integer", "minimum": 1, "description": "Input tokens allowed" },
                    "keep_tool_results": { "type": "integer", "minimum": 0, "default": 4 },
                    "keep_turns": { "type": "integer", "minimum": 0, "default": 2, "description": "0 is treated as 1" },
                    "summarize": {
                        "oneOf": [ { "type": "boolean" }, nested(json!({ "model": model() }), &[]) ]
                    }
                }),
                &[]
            )
        ]
    })
}

/// Builds without subagents accept the key, so that a document can list none.
#[cfg(not(feature = "subagents"))]
fn subagents() -> Json {
    json!({ "description": "Needs a build with subagents, unless the list is empty." })
}

/// The schema of `subagents`.
#[cfg(feature = "subagents")]
fn subagents() -> Json {
    json!({
        "description": "Workflows the model may start as tools: each runs as a child run of this run with its own \
                        context, sharing the run's step budget, deadline and depth limit. An approval inside a \
                        child pauses the whole run. Only workflows this host serves can be listed.",
        "type": "array",
        "items": nested(
            json!({
                "workflow": { "type": "string" },
                "description": { "type": "string", "description": "What the workflow does, for the model" },
                "handoff": { "type": "boolean", "default": false, "description": "Its answer becomes this agent's answer" }
            }),
            &["workflow", "description"]
        )
    })
}

/// Builds without memory accept the key, so that a document can say `off`.
/// The node refuses any other value when it is built.
#[cfg(not(feature = "memory"))]
fn long_term_memory() -> Json {
    json!({ "description": "Needs a build with long term memory, unless it is `off`." })
}

/// The schema of `long_term_memory`.
#[cfg(feature = "memory")]
fn long_term_memory() -> Json {
    json!({
        "description": "Notes the agent saves with the tools memory/remember, memory/recall and \
                        memory/forget and finds again in later runs, per user. `auto` also adds \
                        matching notes to the request when a run starts. Needs a host with a memory \
                        store.",
        "oneOf": [
            { "type": "string", "enum": ["auto", "off"] },
            { "type": "boolean" },
            nested(
                json!({
                    "agent": { "type": "string", "description": "The agent the memory belongs to (default: the workflow name)" },
                    "user": template("The user the run is for (default `{{#sys.user_id#}}`)"),
                    "recall": { "type": "string", "enum": ["auto", "off"], "default": "auto" },
                    "write": { "type": "string", "enum": ["guarded", "review", "open", "off"], "default": "guarded" },
                    "graph": {
                        "description": "Read each saved note into a memory graph of entities and relations with \
                                        periods (`true`: with the node's model, or `{model: {provider, name}}`)",
                        "oneOf": [ { "type": "boolean" }, nested(json!({ "model": model() }), &["model"]) ]
                    }
                }),
                &[]
            )
        ]
    })
}

pub(crate) fn question_classifier() -> NodeDescriptor {
    let descriptor = question_classifier_base();
    #[cfg(feature = "pii-guard")]
    let descriptor = with_pii_guard(descriptor);
    descriptor
}

fn question_classifier_base() -> NodeDescriptor {
    let class = nested(
        json!({
            "id": { "type": "string", "minLength": 1 },
            "name": { "type": "string", "minLength": 1 },
            "label": { "type": "string" },
            "description": { "type": "string", "description": "When the class applies (used by the typesafe engine)" }
        }),
        &["id", "name"],
    );
    let probability = |d: &str| json!({ "type": "number", "minimum": 0, "maximum": 1, "description": d });
    base("question-classifier", "Question Classifier", "tags")
        .describe(
            "Asks a model to pick one of the configured classes and takes the edge whose handle is the \
             class id. An unrecognized answer fails the node unless `fallback_class` is set. With \
             `model.provider: typesafe` the decision comes from TypeSafe's System One API (Jev), with \
             calibrated probabilities, confidence thresholds and an optional companion yes/no check.",
        )
        .schema(object(
            json!({
                "model": model(),
                "query_variable_selector": selector(),
                "query": selector(),
                "classes": { "type": "array", "items": class, "minItems": 1 },
                "instruction": template("Extra classification instructions"),
                "memory": memory(),
                "vision": vision(),
                "fallback_class": { "type": "string" },
                "engine": { "type": "string", "enum": ["chat", "typesafe"], "default": "chat" },
                "min_confidence": probability("typesafe engine: minimum decision confidence"),
                "min_probability": probability("typesafe engine: minimum probability of the chosen class"),
                "companion_noul": { "type": "boolean", "default": false, "description": "typesafe engine: also ask whether any class fits" },
                "companion_threshold": probability("typesafe engine: minimum probability that some class fits")
            }),
            &["model", "classes"],
        ))
        .output(OutputDescriptor::new("class_id", ValueType::String))
        .output(OutputDescriptor::new("class_name", ValueType::String))
        .output(OutputDescriptor::new("class_label", ValueType::String))
        .output(
            OutputDescriptor::new("probabilities", ValueType::Object)
                .describe("typesafe engine: probability of each class id"),
        )
        .output(OutputDescriptor::new("confidence", ValueType::Float).describe("typesafe engine: decision confidence"))
        .output(usage_output())
        .handles(Handles::Dynamic { config_path: Some("classes[].id".into()) })
}

#[cfg(feature = "typesafe")]
pub(crate) fn system_one() -> NodeDescriptor {
    let any_text = json!({ "description": "Text template, or structured JSON whose strings are templates" });
    let question = json!({
        "type": "object",
        "properties": {
            "type": { "type": "string", "enum": ["choice", "score", "noul", "box"] },
            "instructions": any_text,
            "criteria": {
                "description": "choice: {option: description} or [option, ...]; score: ordered levels; noul: {true, false}",
                "type": ["object", "array"]
            }
        },
        "required": ["type"]
    });
    let probability = |d: &str| json!({ "type": "number", "minimum": 0, "maximum": 1, "description": d });
    base("system-one", "System One (Jev)", "gauge")
        .describe(
            "Asks TypeSafe's System One API typed questions (choice, score, yes/no, box) about a state in one \
             fast request and returns calibrated probabilities and confidence. With `route_by`, branches on a \
             choice question's option (or `low_confidence` below the thresholds).",
        )
        .schema(object(
            json!({
                "model": { "description": "Model name or alias (default jev-latest)", "oneOf": [ { "type": "string" }, model() ] },
                "state": any_text,
                "state_selector": selector(),
                "images": { "type": "object", "additionalProperties": selector(), "description": "Image file variables, referenced from state by name" },
                "questions": { "type": "object", "additionalProperties": question, "minProperties": 1 },
                "route_by": { "type": "string", "description": "Choice question to branch on" },
                "min_confidence": probability("Below it, take the `low_confidence` handle"),
                "min_probability": probability("Below it, take the `low_confidence` handle"),
                "long_context": { "type": "boolean", "default": false },
                "allow_missing": { "type": "boolean", "default": false, "description": "Placeholders for missing variables become null instead of failing" }
            }),
            &["questions"],
        ))
        .output(OutputDescriptor::new("answers", ValueType::Object).describe("Typed answer per question name"))
        .output(OutputDescriptor::new("model", ValueType::String).describe("Versioned model id that answered"))
        .output(usage_output())
        .dynamic_outputs()
        .handles(Handles::Dynamic { config_path: Some("questions.{route_by}.criteria".into()) })
}

pub(crate) fn parameter_extractor() -> NodeDescriptor {
    let descriptor = parameter_extractor_base();
    #[cfg(feature = "pii-guard")]
    let descriptor = with_pii_guard(descriptor);
    descriptor
}

fn parameter_extractor_base() -> NodeDescriptor {
    let parameter = nested(
        json!({
            "name": { "type": "string", "minLength": 1 },
            "type": {
                "type": "string",
                "enum": ["string", "number", "boolean", "bool", "object", "select", "array[string]", "array[number]", "array[boolean]", "array[object]"]
            },
            "description": { "type": "string" },
            "required": { "type": "boolean", "default": false },
            "options": { "type": "array", "items": { "type": "string" } }
        }),
        &["name", "type"],
    );
    base("parameter-extractor", "Parameter Extractor", "filter")
        .describe(
            "Extracts typed parameters from text using function calling or a JSON prompt. Outputs each \
             parameter plus `__is_success` / `__reason`.",
        )
        .schema(object(
            json!({
                "model": model(),
                "query": selector(),
                "parameters": { "type": "array", "items": parameter, "minItems": 1 },
                "instruction": template("Extra extraction instructions"),
                "reasoning_mode": { "type": "string", "enum": ["function_call", "prompt"], "default": "function_call" },
                "memory": memory(),
                "vision": vision()
            }),
            &["model", "query", "parameters"],
        ))
        .output(
            OutputDescriptor::new("__is_success", ValueType::Integer)
                .describe("1 when every required parameter was extracted"),
        )
        .output(OutputDescriptor::new("__reason", ValueType::String))
        .output(OutputDescriptor::new("__usage", ValueType::Object))
        .output(usage_output())
        .dynamic_outputs()
}

pub(crate) fn agent() -> NodeDescriptor {
    let descriptor = agent_base();
    #[cfg(feature = "pii-guard")]
    let descriptor = with_pii_guard(descriptor);
    descriptor
}

fn agent_base() -> NodeDescriptor {
    let tool = json!({
        "oneOf": [
            { "type": "string", "description": "`provider/tool` or `provider/*`" },
            nested(json!({ "provider": { "type": "string" }, "name": { "type": "string" } }), &["provider", "name"])
        ]
    });
    let descriptor = base("agent", "Agent", "bot")
        .describe(
            "Tool-calling agent loop: the model calls tools (native, MCP or plugin) until it answers or \
             `max_iterations` is reached. Tool calls can run in parallel and selected tools can require \
             human approval (the run pauses). Streams the final answer as `text`.",
        )
        .schema(object(
            with_context_window(json!({
                "model": model(),
                "instruction": template("System prompt"),
                "query": template("User turn (default `{{#sys.query#}}`)"),
                "tools": { "type": "array", "items": tool },
                "max_iterations": { "type": "integer", "minimum": 1, "maximum": 100, "default": 10 },
                "max_tool_calls_per_turn": { "type": "integer", "minimum": 1 },
                "max_tool_calls": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Tool calls in one run of the step, over all its turns"
                },
                "budget": {
                    "type": "object",
                    "additionalProperties": false,
                    "description": "This step's own token and cost limit, next to the run's",
                    "properties": {
                        "max_total_tokens": { "type": "integer", "minimum": 1 },
                        "max_cost_micros": { "type": "integer", "minimum": 1 }
                    }
                },
                "parallel_tool_calls": { "type": "boolean", "default": true },
                "memory": memory(),
                "vision": vision(),
                "require_approval": { "type": "array", "items": { "type": "string" } },
                "auto_approve": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Tools that run without approval although they declare a send or pay effect"
                },
                "ask_before_effects": {
                    "type": "array",
                    "items": { "type": "string", "enum": ["read", "write", "send", "pay"] },
                    "description": "Effects that wait for a person besides send and pay, e.g. [write]"
                },
                "max_tool_output_chars": { "type": "integer", "minimum": 1, "default": 32000 },
                "keep_tool_images": { "type": ["integer", "null"], "minimum": 0, "default": 3 },
                "stream_tool_turns": { "type": "boolean", "default": true },
                "tool_context": {
                    "type": "object",
                    "description": "Per provider, named values (templates) sent to its tools beside the arguments; \
                                    never shown to the model or recorded. The provider must accept secrets.",
                    "additionalProperties": { "type": "object", "additionalProperties": { "type": "string" } }
                },
                "skills": {
                    "type": "array",
                    "description": "Installed skills the agent may load on demand. Tools granted to a skill are \
                                    offered after the skill was loaded. Needs a host with a skill store.",
                    "items": { "type": "string" }
                },
                "learning": nested(
                    json!({
                        "agent": {
                            "type": "string",
                            "description": "The agent whose approved lessons are added to the system prompt"
                        },
                        "user": template("The user the run is for; that user's lessons are added too")
                    }),
                    &["agent"]
                ),
                "long_term_memory": long_term_memory(),
                "subagents": subagents(),
                "max_parallel_subagents": { "type": "integer", "minimum": 1, "default": 4 },
                "max_subagent_calls": { "type": "integer", "minimum": 1, "default": 16 },
                "retry_safe_tools": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Tools called again when an attempt was cut while they ran (a retry, a resumed preempt): `provider/name`, the name the model sees, `provider/*` or `*`. The recall of the agent's own memory and the skill tools always are. Any other cut call is not repeated: the model reads that its outcome is unknown."
                }
            })),
            &["model"],
        ))
        .output(OutputDescriptor::new("text", ValueType::String).streaming().describe("Final answer"))
        .output(
            OutputDescriptor::new("tool_calls", ValueType::ArrayObject)
                .describe("[{name, provider, tool, arguments, result, is_error, images}]"),
        )
        .output(
            OutputDescriptor::new("ui", ValueType::ArrayObject)
                .describe("UI blocks (cards, charts, tables) the tools returned, for the host to render"),
        );
    #[cfg(feature = "tool-files")]
    let descriptor = descriptor.output(
        OutputDescriptor::new("files", ValueType::ArrayFile)
            .describe("Files returned by the tools the agent called (for example files it wrote)"),
    );
    #[cfg(feature = "memory")]
    let descriptor = descriptor.output(OutputDescriptor::new("turn_digest", ValueType::String).describe(
        "Only when tools were called: what each did, short, for the history of the next turn of a conversation",
    ));
    #[cfg(feature = "context")]
    let descriptor =
        descriptor.output(OutputDescriptor::new("context", ValueType::Object).describe(
            "Only when the conversation was trimmed to fit the context window: {removed_messages, placeholders, cut_results, summarized, unsummarized_messages}",
        ));
    descriptor
        .output(OutputDescriptor::new("iterations", ValueType::Integer))
        .output(
            OutputDescriptor::new("stopped_reason", ValueType::String).describe("completed | max_iterations | length"),
        )
        .output(usage_output())
}
