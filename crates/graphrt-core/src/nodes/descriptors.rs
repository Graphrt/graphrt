//! Catalog descriptors for the built-in core nodes.

use serde_json::json;

use crate::catalog::schema::{
    conditions, deprecated_alias, key_condition, logical_operator, nested, object, selector, template, value_type,
};
use crate::catalog::{Handles, NodeCategory, NodeDescriptor, OutputDescriptor};
use crate::value::ValueType;

const SOURCE: &str = "builtin";

fn base(kind: &str, title: &str, category: NodeCategory, icon: &str) -> NodeDescriptor {
    NodeDescriptor::new(kind, title, category).icon(icon).source(SOURCE)
}

pub(crate) fn start() -> NodeDescriptor {
    let variable = nested(
        json!({
            "variable": { "type": "string", "minLength": 1 },
            "label": { "type": "string" },
            "type": value_type(),
            "required": { "type": "boolean", "default": false },
            "default": {},
            "options": { "type": "array", "items": { "type": "string" } },
            "max_length": { "type": "integer", "minimum": 0 }
        }),
        &["variable"],
    );
    base("start", "Start", NodeCategory::Io, "play")
        .describe("Entry point. Validates and coerces run inputs and exposes them as outputs.")
        .schema(object(json!({ "variables": { "type": "array", "items": variable } }), &[]))
        .dynamic_outputs()
}

pub(crate) fn end() -> NodeDescriptor {
    let output = nested(
        json!({ "variable": { "type": "string", "minLength": 1 }, "value_selector": selector(), "value_type": value_type() }),
        &["variable", "value_selector"],
    );
    base("end", "End", NodeCategory::Io, "flag")
        .describe("Collects selected values as the run outputs.")
        .schema(object(json!({ "outputs": { "type": "array", "items": output } }), &[]))
        .dynamic_outputs()
}

pub(crate) fn answer() -> NodeDescriptor {
    base("answer", "Answer", NodeCategory::Io, "message")
        .describe("Renders a reply template. Referenced streaming outputs are relayed to the user in order.")
        .schema(object(json!({ "answer": template("Reply template with {{#node.var#}} placeholders") }), &["answer"]))
        .output(OutputDescriptor::new("answer", ValueType::String).describe("Rendered reply text"))
        .output(OutputDescriptor::new("files", ValueType::ArrayFile).describe("Files referenced by the template"))
}

pub(crate) fn if_else() -> NodeDescriptor {
    let case = nested(
        json!({
            "case_id": { "type": "string", "minLength": 1 },
            "logical_operator": logical_operator(),
            "conditions": conditions()
        }),
        &["case_id"],
    );
    base("if-else", "If / Else", NodeCategory::Logic, "split")
        .describe(
            "Takes the edge of the first case whose conditions hold, or the `false` edge. \
             Legacy single-case configs (top-level `conditions`) use case id `true`.",
        )
        .schema(object(
            json!({
                "cases": { "type": "array", "items": case },
                "conditions": conditions(),
                "logical_operator": logical_operator()
            }),
            &[],
        ))
        .output(OutputDescriptor::new("result", ValueType::Boolean).describe("Whether any case matched"))
        .output(OutputDescriptor::new("selected_case_id", ValueType::String).describe("Matched case id, or null"))
        .handles(Handles::Dynamic { config_path: Some("cases[].case_id + \"false\"".into()) })
}

#[cfg(feature = "jinja")]
pub(crate) fn template_transform() -> NodeDescriptor {
    base("template-transform", "Template", NodeCategory::Transform, "braces")
        .describe("Renders a sandboxed Jinja2 template (fuel and output-size limited) from bound variables.")
        .schema(object(
            json!({
                "template": { "type": "string", "description": "Jinja2 template" },
                "variables": crate::catalog::schema::variable_bindings()
            }),
            &["template"],
        ))
        .output(OutputDescriptor::new("output", ValueType::String))
}

#[cfg(feature = "delay")]
pub(crate) fn delay() -> NodeDescriptor {
    let seconds = |description: &str| {
        json!({
            "description": description,
            "anyOf": [{ "type": "number", "minimum": 0, "maximum": 86400 }, template("A template that renders to a number of seconds")]
        })
    };
    base("delay", "Delay", NodeCategory::Logic, "clock")
        .describe(
            "Waits before the run goes on: a fixed number of seconds, or a new random pick between two bounds each \
             time it runs (so the items of a loop do not go out at a fixed rhythm). The wait counts toward the \
             node's timeout.",
        )
        .schema(object(
            json!({
                "seconds": seconds("A fixed wait, in seconds"),
                "min_seconds": seconds("The shortest wait of a random one (give `max_seconds` too)"),
                "max_seconds": seconds("The longest wait of a random one (give `min_seconds` too)")
            }),
            &[],
        ))
        .output(
            OutputDescriptor::new("waited_ms", ValueType::Integer)
                .describe("The wait that was picked, in milliseconds"),
        )
        .output(OutputDescriptor::new("waited_seconds", ValueType::Number).describe("The same wait in seconds"))
}

#[cfg(feature = "assert")]
pub(crate) fn assert() -> NodeDescriptor {
    let check = nested(
        json!({
            "id": { "type": "string", "minLength": 1, "description": "Name of the check in the error and in `results` (default `check N`)" },
            "that": { "type": "string", "minLength": 1, "description": "Expression (Jinja2 syntax) that must be true" },
            "message": { "type": "string", "description": "What went wrong when it is not, a template that can read the values (default: the expression)" },
            "actual": { "type": "string", "description": "Expression for the value shown in the error (default: the values `that` reads)" }
        }),
        &["that"],
    );
    base("assert", "Assert", NodeCategory::Logic, "shield-check")
        .describe(
            "A gate: every check is an expression that must be true. When one is not, the run stops with the \
             message you wrote and the value the check saw. When all hold, the outputs say what was verified.",
        )
        .schema(object(
            json!({
                "values": {
                    "type": "object",
                    "additionalProperties": selector(),
                    "description": "The values the checks read, by name: {facts: [extract, facts]}"
                },
                "checks": { "type": "array", "items": check, "minItems": 1 }
            }),
            &["values", "checks"],
        ))
        .output(
            OutputDescriptor::new("passed", ValueType::Boolean)
                .describe("Always true: a failed assertion stops the run"),
        )
        .output(OutputDescriptor::new("checked", ValueType::Integer).describe("The number of checks"))
        .output(OutputDescriptor::new("results", ValueType::ArrayObject).describe("[{id, that, passed}]"))
        .output(OutputDescriptor::new("notes", ValueType::String).describe("The checks, one per line"))
}

#[cfg(feature = "text-check")]
pub(crate) fn text_check() -> NodeDescriptor {
    let mut properties = crate::text_check::rules_schema();
    if let Some(map) = properties.as_object_mut() {
        map.insert(
            "text".into(),
            json!({
                "description": "The value to check (every string and number in it), or a list of values",
                "anyOf": [selector(), { "type": "array", "items": selector(), "minItems": 1 }]
            }),
        );
        map.insert(
            "issues".into(),
            json!({ "type": "array", "items": selector(), "description": "Issues found by other checks, counted in" }),
        );
        map.insert("on_fail".into(), json!({ "type": "string", "enum": ["output", "error"], "default": "output" }));
    }
    base("text-check", "Text Check", NodeCategory::Transform, "spell-check")
        .describe(
            "Checks the text of values against rules: phrases, patterns, email addresses and phone numbers that must \
             not appear, texts that must, and the number of paragraphs of a field. Counts in the issues of other \
             checks (an llm node's `unsupported`).",
        )
        .schema(object(properties, &["text"]))
        .output(OutputDescriptor::new("passed", ValueType::Boolean).describe("No issue was found"))
        .output(OutputDescriptor::new("issues", ValueType::ArrayObject).describe("[{field, rule, message, found?}]"))
        .output(OutputDescriptor::new("issues_total", ValueType::Integer))
        .output(
            OutputDescriptor::new("notes", ValueType::String)
                .describe("The issues, one per line, for a revision prompt"),
        )
        .output(
            OutputDescriptor::new("fixed", ValueType::Any)
                .describe("The value with the `replace` of the forbid rules applied"),
        )
}

#[cfg(feature = "fact-set")]
pub(crate) fn fact_set() -> NodeDescriptor {
    let source = json!({
        "type": "object",
        "properties": {
            "node": { "type": "string", "description": "The node the value came from (default: the node of `value`)" },
            "query": { "type": "string", "description": "The query that produced it, a template" },
            "file": { "type": "string", "description": "The file it was read from, a template" },
            "row": { "type": ["integer", "string"], "description": "The row in the result or file" },
            "column": { "type": "string", "description": "The column in the result or file" },
            "params": { "type": "array", "description": "The parameters of the query, templates (a secret shows as `[secret]`)" },
            "connection": { "type": "string", "description": "The database the query ran on, without credentials" }
        },
        "additionalProperties": false
    });
    let table = nested(
        json!({
            "id": { "type": "string", "minLength": 1, "description": "Start of every id: `<id>.<key>.<column>`" },
            "from": selector(),
            "key": { "type": "string", "description": "The column whose value names a row in the id (default: the row number)" },
            "columns": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "The cells that are facts" },
            "unit": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Unit by column" },
            "source": source.clone(),
            "max": { "type": "integer", "minimum": 1, "maximum": 5000, "default": 200, "description": "Most facts of the table" },
            "on_over": { "type": "string", "enum": ["error", "truncate"], "default": "error" }
        }),
        &["id", "from", "columns"],
    );
    let fact = nested(
        json!({
            "id": { "type": "string", "minLength": 1, "description": "What a narrative cites: letters, digits, `_`, `-`, `.`" },
            "label": { "type": "string" },
            "value": selector(),
            "unit": { "type": "string" },
            "source": source
        }),
        &["id", "value"],
    );
    base("fact-set", "Fact Set", NodeCategory::Transform, "list-tree")
        .describe(
            "Collects the figures of a report as facts: an id, the value and where it came from (node, query, file, \
             row, column, time). A model's narrative cites the ids and `graphrt trace` follows them back.",
        )
        .schema(object(
            json!({
                "facts": { "type": "array", "items": fact },
                "tables": { "type": "array", "items": table, "description": "Tables (a query result, a file) whose cells are facts" },
                "on_missing": { "type": "string", "enum": ["error", "skip"], "default": "error" },
                "capture_sql": {
                    "type": "boolean", "default": true,
                    "description": "Record the query, parameters and connection of a SQL node as the source of a fact read from it"
                }
            }),
            &[],
        ))
        .output(OutputDescriptor::new("facts", ValueType::ArrayObject).describe("[{id, label?, value, unit?, source}]"))
        .output(OutputDescriptor::new("count", ValueType::Integer))
        .output(OutputDescriptor::new("skipped", ValueType::ArrayString).describe("Ids left out (`on_missing: skip`)"))
        .output(OutputDescriptor::new("truncated", ValueType::ArrayString).describe("Ids a table left out (`on_over: truncate`)"))
        .output(OutputDescriptor::new("listing", ValueType::String).describe("One fact per line, for a prompt"))
}

#[cfg(feature = "rule-check")]
pub(crate) fn rule_check() -> NodeDescriptor {
    let rule = nested(
        json!({
            "id": { "type": "string", "minLength": 1, "description": "Name of the rule in its flags" },
            "when": { "type": "string", "minLength": 1, "description": "Expression (Jinja2 syntax): the rule raises a flag when it is true" },
            "message": { "type": "string", "description": "The flag's message, a template" },
            "severity": { "type": "string", "enum": ["error", "warning", "info"], "default": "warning" },
            "section": { "type": "string", "description": "What the flag is about (a report section), a template" },
            "for_each": { "type": "string", "description": "Expression giving a list: the rule is checked for every item, as `item` (and `index`, from 0)" }
        }),
        &["id", "when", "message"],
    );
    base("rule-check", "Rule Check", NodeCategory::Transform, "list-checks")
        .describe(
            "Checks values against declarative rules: an expression, a severity and a message each, optionally for \
             every item of a list. Raises flags such as the quality checks of a report, and can fail the run on an \
             error flag.",
        )
        .schema(object(
            json!({
                "values": {
                    "type": "object",
                    "additionalProperties": selector(),
                    "description": "The values the rules read, by name: {facts: [extract, facts]}"
                },
                "rules": { "type": "array", "items": rule, "minItems": 1 },
                "on_fail": { "type": "string", "enum": ["output", "error"], "default": "output" }
            }),
            &["values", "rules"],
        ))
        .output(OutputDescriptor::new("passed", ValueType::Boolean).describe("No flag of severity `error` was raised"))
        .output(
            OutputDescriptor::new("flags", ValueType::ArrayObject).describe("[{rule, severity, section?, message}]"),
        )
        .output(OutputDescriptor::new("errors", ValueType::Integer))
        .output(OutputDescriptor::new("warnings", ValueType::Integer))
        .output(OutputDescriptor::new("infos", ValueType::Integer))
        .output(OutputDescriptor::new("notes", ValueType::String).describe("The flags, one per line"))
}

pub(crate) fn aggregator() -> NodeDescriptor {
    let group = nested(
        json!({ "group_name": { "type": "string", "minLength": 1 }, "variables": { "type": "array", "items": selector() } }),
        &["group_name"],
    );
    base("variable-aggregator", "Variable Aggregator", NodeCategory::Transform, "merge")
        .describe(
            "Outputs the first non-null value among the listed selectors (typically one per branch). \
             With groups enabled, outputs one `{output}` object per group.",
        )
        .schema(object(
            json!({
                "variables": { "type": "array", "items": selector() },
                "advanced_settings": nested(
                    json!({ "group_enabled": { "type": "boolean", "default": false }, "groups": { "type": "array", "items": group } }),
                    &[]
                )
            }),
            &[],
        ))
        .output(OutputDescriptor::new("output", ValueType::Any).describe("First non-null value (ungrouped mode)"))
        .dynamic_outputs()
}

fn assign_operation() -> serde_json::Value {
    json!({
        "type": "string",
        "enum": ["over-write", "overwrite", "clear", "set", "append", "extend", "remove-first", "remove-last", "+=", "-=", "*=", "/="]
    })
}

fn assigner_schema() -> serde_json::Value {
    let item = nested(
        json!({
            "variable_selector": selector(),
            "input_type": { "type": "string", "enum": ["variable", "constant"], "default": "constant" },
            "operation": assign_operation(),
            "value": { "description": "Constant value, or a selector when input_type is `variable`" }
        }),
        &["variable_selector", "operation"],
    );
    object(
        json!({
            "items": { "type": "array", "items": item },
            "assigned_variable_selector": selector(),
            "input_variable_selector": selector(),
            "write_mode": assign_operation()
        }),
        &[],
    )
}

pub(crate) fn assigner() -> NodeDescriptor {
    base("assigner", "Variable Assigner", NodeCategory::Transform, "pencil")
        .describe(
            "Writes conversation, loop or other variables. All items are validated before any write is \
             committed; writes to `sys` and `env` are rejected.",
        )
        .schema(assigner_schema())
}

/// `variable-assigner` accepts both assigner and aggregator configs (detected by shape).
pub(crate) fn variable_assigner() -> NodeDescriptor {
    let mut schema = assigner_schema();
    let aggregator_props = aggregator().config_schema.get("properties").cloned();
    if let (Some(props), Some(serde_json::Value::Object(extra))) =
        (schema.get_mut("properties").and_then(serde_json::Value::as_object_mut), aggregator_props)
    {
        props.extend(extra);
    }
    base("variable-assigner", "Variable Assigner", NodeCategory::Transform, "pencil")
        .describe(
            "Assigner for configs with `items` / `assigned_variable_selector`; variable aggregator for \
             configs with `variables`.",
        )
        .schema(schema)
        .dynamic_outputs()
}

pub(crate) fn list_operator() -> NodeDescriptor {
    base("list-operator", "List Operator", NodeCategory::Transform, "list")
        .describe("Filters, sorts, extracts and limits the items of an array.")
        .schema(object(
            json!({
                "variable": selector(),
                "filter_by": nested(json!({ "enabled": { "type": "boolean" }, "conditions": { "type": "array", "items": key_condition() } }), &[]),
                "extract_by": nested(json!({ "enabled": { "type": "boolean" }, "serial": { "description": "1-based index (number, string or template)" } }), &[]),
                "order_by": nested(json!({ "enabled": { "type": "boolean" }, "key": { "type": "string" }, "value": { "type": "string", "enum": ["asc", "desc"] } }), &[]),
                "limit": nested(json!({ "enabled": { "type": "boolean" }, "size": { "type": "integer" } }), &[])
            }),
            &["variable"],
        ))
        .output(OutputDescriptor::new("result", ValueType::ArrayAny))
        .output(OutputDescriptor::new("first_record", ValueType::Any))
        .output(OutputDescriptor::new("last_record", ValueType::Any))
}

pub(crate) fn iteration() -> NodeDescriptor {
    base("iteration", "Iteration", NodeCategory::Logic, "repeat")
        .describe(
            "Runs its body once per array item (`<id>.item`, `<id>.index`), sequentially or with bounded \
             parallelism. Output order always matches input order.",
        )
        .schema(object(
            json!({
                "iterator_selector": selector(),
                "output_selector": selector(),
                "is_parallel": { "type": "boolean", "default": false },
                "parallel_nums": { "type": "integer", "minimum": 1, "maximum": 100, "default": 10 },
                "error_handle_mode": { "type": "string", "enum": ["terminated", "continue-on-error", "remove-abnormal-output"], "default": "terminated" },
                "flatten_output": { "type": "boolean", "default": true },
                "max_failed_ratio": {
                    "type": "number", "minimum": 0, "maximum": 1,
                    "description": "Fail the node when the share of failed items is above this (continue-on-error and remove-abnormal-output)"
                },
                "start_node_id": { "type": "string", "description": "Ignored; the body entry is detected" }
            }),
            &["iterator_selector"],
        ))
        .output(OutputDescriptor::new("output", ValueType::ArrayAny).describe("Per-item results in input order"))
        .output(OutputDescriptor::new("errors", ValueType::ArrayObject).describe(
            "[{index, error_type, error}] of failed items in continue-on-error and remove-abnormal-output mode",
        ))
        .container()
}

pub(crate) fn loop_node() -> NodeDescriptor {
    let input_type = json!({ "type": "string", "enum": ["constant", "variable"], "default": "constant" });
    let var = nested(
        json!({
            "name": { "type": "string", "minLength": 1 },
            "type": value_type(),
            "input_type": input_type,
            "value": { "description": "A literal (input_type `constant`) or a selector (`variable`)" },
            "label": deprecated_alias(json!({ "type": "string", "minLength": 1 }), "name"),
            "var_type": deprecated_alias(value_type(), "type"),
            "value_type": deprecated_alias(input_type.clone(), "input_type")
        }),
        &[],
    );
    base("loop", "Loop", NodeCategory::Logic, "loop")
        .describe(
            "Runs its body repeatedly until a break condition holds, a `loop-end` node runs, or `loop_count` \
             rounds complete. Outputs the loop variables and `loop_round`.",
        )
        .schema(object(
            json!({
                "loop_count": { "type": "integer", "minimum": 1, "maximum": 10000, "default": 1 },
                "break_conditions": conditions(),
                "logical_operator": logical_operator(),
                "loop_variables": { "type": "array", "items": var }
            }),
            &[],
        ))
        .output(OutputDescriptor::new("loop_round", ValueType::Integer))
        .dynamic_outputs()
        .container()
}

pub(crate) fn iteration_start() -> NodeDescriptor {
    base("iteration-start", "Iteration Start", NodeCategory::Logic, "play")
        .describe("Entry marker of an iteration body.")
        .schema(object(json!({}), &[]))
}

pub(crate) fn loop_start() -> NodeDescriptor {
    base("loop-start", "Loop Start", NodeCategory::Logic, "play")
        .describe("Entry marker of a loop body.")
        .schema(object(json!({}), &[]))
}

pub(crate) fn loop_end() -> NodeDescriptor {
    base("loop-end", "Loop Break", NodeCategory::Logic, "stop")
        .describe("Breaks the enclosing loop after the current round.")
        .schema(object(json!({}), &[]))
}

pub(crate) fn human_input() -> NodeDescriptor {
    #[cfg_attr(not(feature = "human-input-options"), allow(unused_mut))]
    let mut field_properties = json!({
        "name": { "type": "string", "minLength": 1 },
        "variable": { "type": "string", "minLength": 1 },
        "label": { "type": "string" },
        "type": { "type": "string", "default": "text" },
        "required": { "type": "boolean", "default": false },
        "default": {}
    });
    #[cfg(feature = "human-input-options")]
    if let Some(properties) = field_properties.as_object_mut() {
        properties.insert("options".to_owned(), json!({ "type": "array", "items": {} }));
    }
    let field = nested(field_properties, &[]);
    let action = nested(json!({ "id": { "type": "string", "minLength": 1 }, "title": { "type": "string" } }), &["id"]);
    base("human-input", "Human Input", NodeCategory::Human, "user")
        .describe(
            "Pauses the run with a rendered form. Resume with `{action, values}`; the action id selects the \
             outgoing edge and the values become outputs.",
        )
        .schema(object(
            json!({
                "prompt": template("Message shown to the reviewer"),
                "content": template("Alias of `prompt`"),
                "form": nested(json!({ "fields": { "type": "array", "items": field } }), &[]),
                "inputs": { "type": "array", "items": field },
                "actions": { "type": "array", "items": action, "description": "Defaults to a single `submit` action" },
                "expire_after_ms": { "type": "integer", "minimum": 0, "description": "How long the host should wait for a response (reported as `timeout_ms` in the pause data)" },
                "on_expire": {
                    "description": "What the host does when the request expires: `stop` (default) or answer with one of the actions (reported as `on_expire` in the pause data; `graphrt serve --expire-approvals` carries it out, the engine itself does not)",
                    "oneOf": [
                        { "const": "stop" },
                        nested(json!({ "action": { "type": "string", "minLength": 1 } }), &["action"])
                    ]
                }
            }),
            &[],
        ))
        .output(OutputDescriptor::new("action", ValueType::String).describe("Selected action id"))
        .dynamic_outputs()
        .handles(Handles::Dynamic { config_path: Some("actions[].id (default: submit)".into()) })
}

#[cfg(feature = "subagents")]
pub(crate) fn workflow() -> NodeDescriptor {
    base("workflow", "Workflow", NodeCategory::Logic, "workflow")
        .describe(
            "Runs another workflow as one step: a child run of the same run with the given start inputs. \
             Its outputs are the child's run outputs. A paused child pauses the run.",
        )
        .schema(object(
            json!({
                "workflow": { "type": "string", "pattern": "^[A-Za-z0-9_-]{1,64}$", "description": "The workflow to run, by name (its file name without the extension, next to this workflow)" },
                "inputs": { "type": "object", "description": "Start inputs of the workflow: values, or templates with {{#node.var#}} placeholders (exactly one placeholder keeps the value's type)" }
            }),
            &["workflow"],
        ))
        .dynamic_outputs()
}
