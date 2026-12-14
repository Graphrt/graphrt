//! `assert`: a gate in the middle of a workflow. Every check is an expression
//! that must be true (`facts.rows | length > 0`, Jinja2 syntax, the same
//! sandboxed engine as `rule-check` and `template-transform`); when one is not,
//! the node fails and the run stops with the message the author wrote and the
//! value the expression saw.
//!
//! `rule-check` is the other way round: its `when` is the problem, its flags have
//! severities and it only fails with `on_fail: error`. `assert` is for the
//! checks that must hold for the run to make sense (an export that returned
//! rows, a total that is not zero), so there is no severity and no `on_fail`.
//!
//! A key the data does not have is undefined and a selector with no value is
//! none, as in `rule-check`: both are false in a condition, so a check on a
//! value that is missing fails instead of passing by accident.
//!
//! Every check is evaluated, so one failed run names every failed check (the
//! first [`CHECKS_IN_ERROR`]). The error has kind `assertion_failed`.
//!
//! Outputs: `passed` (always true: a failed assertion has no outputs), `checked`
//! (the number of checks), `results` (`[{id, that, passed}]`) and `notes` (one
//! line per check), so a later node can say what was verified.

use std::sync::Arc;

use futures::future::BoxFuture;
use indexmap::IndexMap;
use minijinja::{Environment, UndefinedBehavior};
use serde::Deserialize;

use crate::dsl::NodeDoc;
use crate::node::{ConfigError, Node, NodeContext, NodeError, NodeOutput, NodeResult};
use crate::pool::{Selector, VariablePool};
use crate::value::Value;

/// Error kind of a failed assertion.
pub const FAILED: &str = "assertion_failed";
/// Failed checks named in the error message.
const CHECKS_IN_ERROR: usize = 10;
/// The longest value shown in an error, in characters.
const SHOWN_CHARS: usize = 200;

/// One check as written.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckSpec {
    /// Name of the check in the error and in `results`. Defaults to `check N`.
    #[serde(default)]
    pub id: Option<String>,
    /// An expression that must be true.
    pub that: String,
    /// What went wrong when it is not, a template that can read the values.
    /// Defaults to the expression.
    #[serde(default)]
    pub message: Option<String>,
    /// An expression for the value to show in the error. Defaults to the
    /// values the `that` expression reads.
    #[serde(default)]
    pub actual: Option<String>,
}

/// `assert` configuration as written.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssertConfig {
    /// The values the checks read, by name: `{facts: [extract, facts]}`.
    pub values: IndexMap<String, Selector>,
    pub checks: Vec<CheckSpec>,
}

/// A check, resolved when the document is read.
#[derive(Debug)]
struct Check {
    id: String,
    that: String,
    has_message: bool,
    actual: Option<String>,
    /// The values `that` reads, in the order of `values`.
    reads: Vec<String>,
}

/// The `assert` node.
#[derive(Debug)]
pub struct AssertNode {
    values: IndexMap<String, Selector>,
    checks: Vec<Check>,
    /// The messages, compiled once (`message:<n>`).
    env: Arc<Environment<'static>>,
}

fn message_template(index: usize) -> String {
    format!("message:{index}")
}

impl AssertNode {
    pub fn new(doc: &NodeDoc, config: AssertConfig) -> Result<Self, ConfigError> {
        if config.values.is_empty() {
            return Err(ConfigError::new(doc, "give the values the checks read in `values`").at_field("values"));
        }
        if config.checks.is_empty() {
            return Err(ConfigError::new(doc, "give at least one check").at_field("checks"));
        }
        let mut env = super::template_transform::sandboxed_env();
        env.set_undefined_behavior(UndefinedBehavior::Chainable);
        let mut checks: Vec<Check> = Vec::with_capacity(config.checks.len());
        for (index, spec) in config.checks.into_iter().enumerate() {
            let at = |field: &str| format!("checks[{index}].{field}");
            let id = match spec.id {
                Some(id) if id.trim().is_empty() => {
                    return Err(ConfigError::new(doc, "a check `id` is not empty").at_field(at("id")));
                }
                Some(id) => id,
                None => format!("check {}", index + 1),
            };
            if checks.iter().any(|check| check.id == id) {
                return Err(ConfigError::new(doc, format!("two checks have the id `{id}`")).at_field(at("id")));
            }
            let compiled = env.compile_expression(&spec.that).map_err(|e| {
                ConfigError::new(doc, format!("check `{id}`: invalid `that`: {e}")).at_field(at("that"))
            })?;
            let read = compiled.undeclared_variables(false);
            let reads = config.values.keys().filter(|name| read.contains(name.as_str())).cloned().collect();
            if let Some(actual) = &spec.actual {
                env.compile_expression(actual).map_err(|e| {
                    ConfigError::new(doc, format!("check `{id}`: invalid `actual`: {e}")).at_field(at("actual"))
                })?;
            }
            if let Some(message) = &spec.message {
                env.add_template_owned(message_template(index), message.clone()).map_err(|e| {
                    ConfigError::new(doc, format!("check `{id}`: invalid `message`: {e}")).at_field(at("message"))
                })?;
            }
            checks.push(Check { id, that: spec.that, has_message: spec.message.is_some(), actual: spec.actual, reads });
        }
        Ok(Self { values: config.values, checks, env: Arc::new(env) })
    }

    fn compute(&self, pool: &VariablePool) -> Result<NodeOutput, NodeError> {
        let values: Vec<(String, Value)> = self
            .values
            .iter()
            .map(|(name, selector)| (name.clone(), pool.get(selector).unwrap_or(Value::Null)))
            .collect();
        let context: std::collections::BTreeMap<String, minijinja::Value> = values
            .iter()
            .map(|(name, value)| (name.clone(), super::template_transform::to_template_value(value.clone())))
            .collect();
        let context = minijinja::Value::from(context);

        let mut failures: Vec<String> = Vec::new();
        let mut failed = 0_usize;
        let mut results = Vec::with_capacity(self.checks.len());
        for (index, check) in self.checks.iter().enumerate() {
            let holds = self.eval(check, "that", &check.that, context.clone())?.is_true();
            results.push(Value::object([
                ("id", Value::from(check.id.as_str())),
                ("that", Value::from(check.that.as_str())),
                ("passed", Value::Bool(holds)),
            ]));
            if holds {
                continue;
            }
            failed += 1;
            if failures.len() < CHECKS_IN_ERROR {
                failures.push(self.failure(index, check, &values, &context)?);
            }
        }
        if failed > 0 {
            let more = failed.saturating_sub(failures.len());
            let tail = if more > 0 { format!("; and {more} more") } else { String::new() };
            return Err(NodeError::new(
                FAILED,
                format!("assertion failed, {failed} of {} check(s): {}{tail}", self.checks.len(), failures.join("; ")),
            ));
        }
        let notes = self.checks.iter().map(|check| format!("- {}: {}", check.id, check.that)).collect::<Vec<_>>();
        Ok(NodeOutput::new()
            .with("passed", true)
            .with("checked", Value::Int(i64::try_from(self.checks.len()).unwrap_or(i64::MAX)))
            .with("results", Value::array(results))
            .with("notes", notes.join("\n")))
    }

    /// One failed check as a line of the error: the id, the author's message and the value seen.
    fn failure(
        &self,
        index: usize,
        check: &Check,
        values: &[(String, Value)],
        context: &minijinja::Value,
    ) -> Result<String, NodeError> {
        let message = if check.has_message {
            self.env
                .get_template(&message_template(index))
                .and_then(|template| template.render(context.clone()))
                .map_err(|e| NodeError::invalid_input(format!("check `{}`: `message` failed: {e}", check.id)))?
        } else {
            format!("`{}` is not true", check.that)
        };
        let actual = match &check.actual {
            Some(expression) => {
                let value = self.eval(check, "actual", expression, context.clone())?;
                format!("{expression} = {}", shown(&Value::from_json(to_json(&value))))
            }
            None => values
                .iter()
                .filter(|(name, _)| check.reads.contains(name))
                .map(|(name, value)| format!("{name} = {}", shown(value)))
                .collect::<Vec<_>>()
                .join(", "),
        };
        let id = &check.id;
        Ok(if actual.is_empty() { format!("[{id}] {message}") } else { format!("[{id}] {message} (actual: {actual})") })
    }

    fn eval(
        &self,
        check: &Check,
        field: &str,
        expression: &str,
        context: minijinja::Value,
    ) -> Result<minijinja::Value, NodeError> {
        self.env
            .compile_expression(expression)
            .and_then(|compiled| compiled.eval(context))
            .map_err(|e| NodeError::invalid_input(format!("check `{}`: `{field}` failed: {e}", check.id)))
    }
}

/// A template value as JSON, `null` for what has none (undefined).
fn to_json(value: &minijinja::Value) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or(serde_json::Value::Null)
}

/// A value for an error line: JSON, cut at [`SHOWN_CHARS`] characters.
fn shown(value: &Value) -> String {
    let json = value.to_json().to_string();
    if json.chars().count() <= SHOWN_CHARS {
        return json;
    }
    let cut: String = json.chars().take(SHOWN_CHARS).collect();
    format!("{cut}...")
}

impl Node for AssertNode {
    fn run(&self, ctx: NodeContext) -> BoxFuture<'_, NodeResult> {
        Box::pin(async move { self.compute(&ctx.pool).map(Into::into) })
    }

    fn inputs(&self) -> Vec<Selector> {
        self.values.values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn node(config: serde_json::Value) -> Result<AssertNode, ConfigError> {
        let doc = NodeDoc::new("gate", "assert", config);
        AssertNode::new(&doc, crate::node::parse_config(&doc)?)
    }

    fn run(node: &AssertNode, facts: serde_json::Value) -> Result<NodeOutput, NodeError> {
        let mut pool = VariablePool::new();
        pool.insert("extract", "facts", Value::from_json(facts));
        node.compute(&pool)
    }

    fn rows_gate() -> AssertNode {
        node(json!({
            "values": {"facts": ["extract", "facts"]},
            "checks": [
                {"id": "has_rows", "that": "facts.rows | length > 0", "message": "the export returned no rows"},
                {"id": "total_ok", "that": "facts.total > 0", "message": "total is {{ facts.total }}, expected more than 0"}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn a_run_that_meets_every_check_goes_on_with_a_summary() {
        let out = run(&rows_gate(), json!({"rows": [1, 2], "total": 5})).unwrap();
        assert_eq!(out.outputs.get("passed"), Some(&Value::Bool(true)));
        assert_eq!(out.outputs.get("checked"), Some(&Value::Int(2)));
        assert_eq!(
            out.outputs.get("results").map(Value::to_json),
            Some(json!([
                {"id": "has_rows", "that": "facts.rows | length > 0", "passed": true},
                {"id": "total_ok", "that": "facts.total > 0", "passed": true}
            ]))
        );
        assert_eq!(
            out.outputs.get("notes").map(Value::to_text).unwrap(),
            "- has_rows: facts.rows | length > 0\n- total_ok: facts.total > 0"
        );
    }

    #[test]
    fn a_failed_check_stops_the_run_with_the_message_and_the_value_it_saw() {
        let error = run(&rows_gate(), json!({"rows": [], "total": 5})).unwrap_err();
        assert_eq!(error.kind, FAILED);
        assert_eq!(
            error.message,
            "assertion failed, 1 of 2 check(s): [has_rows] the export returned no rows \
             (actual: facts = {\"rows\":[],\"total\":5})"
        );
    }

    #[test]
    fn every_failed_check_is_named_and_a_message_can_read_the_values() {
        let error = run(&rows_gate(), json!({"rows": [], "total": 0})).unwrap_err();
        assert!(error.message.starts_with("assertion failed, 2 of 2 check(s): "), "{}", error.message);
        assert!(error.message.contains("[has_rows] the export returned no rows"), "{}", error.message);
        assert!(error.message.contains("[total_ok] total is 0, expected more than 0"), "{}", error.message);
    }

    #[test]
    fn actual_picks_what_the_error_shows_and_the_default_message_is_the_expression() {
        let node = node(json!({
            "values": {"facts": ["extract", "facts"], "other": ["extract", "other"]},
            "checks": [{"that": "facts.rows | length >= 3", "actual": "facts.rows | length"}]
        }))
        .unwrap();
        let error = run(&node, json!({"rows": [1]})).unwrap_err();
        assert_eq!(
            error.message,
            "assertion failed, 1 of 1 check(s): [check 1] `facts.rows | length >= 3` is not true \
             (actual: facts.rows | length = 1)"
        );
    }

    #[test]
    fn only_the_values_a_check_reads_are_shown_and_long_ones_are_cut() {
        let node = node(json!({
            "values": {"facts": ["extract", "facts"], "other": ["extract", "other"]},
            "checks": [{"id": "big", "that": "facts.rows | length == 0", "message": "rows"}]
        }))
        .unwrap();
        let error = run(&node, json!({"rows": vec!["x".repeat(50); 20]})).unwrap_err();
        assert!(error.message.contains("(actual: facts = {\"rows\":[\"xxx"), "{}", error.message);
        assert!(error.message.ends_with("...)"), "{}", error.message);
        assert!(!error.message.contains("other"), "{}", error.message);
    }

    #[test]
    fn a_value_that_is_missing_fails_the_check_instead_of_passing() {
        let node = node(json!({
            "values": {"gone": ["extract", "gone"]},
            "checks": [{"id": "seen", "that": "gone.rows | length > 0", "message": "no rows"}]
        }))
        .unwrap();
        let error = run(&node, json!({})).unwrap_err();
        assert_eq!(error.kind, FAILED);
        assert!(error.message.contains("[seen] no rows (actual: gone = null)"), "{}", error.message);
    }

    #[test]
    fn many_failures_are_counted_and_only_the_first_are_named() {
        let checks: Vec<serde_json::Value> =
            (0..12).map(|n| json!({"id": format!("c{n}"), "that": "facts.total > 99", "message": "low"})).collect();
        let node = node(json!({"values": {"facts": ["extract", "facts"]}, "checks": checks})).unwrap();
        let error = run(&node, json!({"total": 1})).unwrap_err();
        assert!(error.message.starts_with("assertion failed, 12 of 12 check(s): "), "{}", error.message);
        assert!(error.message.contains("[c9]") && !error.message.contains("[c10]"), "{}", error.message);
        assert!(error.message.ends_with("; and 2 more"), "{}", error.message);
    }

    #[test]
    fn a_check_that_cannot_be_evaluated_fails_the_node_as_invalid_input() {
        let node = node(json!({
            "values": {"facts": ["extract", "facts"]},
            "checks": [{"id": "bad", "that": "facts.total + facts.name > 1"}]
        }))
        .unwrap();
        let error = run(&node, json!({"total": 1, "name": "x"})).unwrap_err();
        assert_eq!(error.kind, "invalid_input");
        assert!(error.message.contains("check `bad`: `that` failed"), "{}", error.message);
    }

    #[test]
    fn inputs_are_the_selected_values() {
        let inputs = rows_gate().inputs();
        assert_eq!(inputs.iter().map(ToString::to_string).collect::<Vec<_>>(), vec!["extract.facts"]);
    }

    #[test]
    fn wrong_configs_are_refused() {
        for (config, says) in [
            (json!({"values": {}, "checks": [{"that": "true"}]}), "give the values"),
            (json!({"values": {"a": ["n", "a"]}, "checks": []}), "at least one check"),
            (json!({"values": {"a": ["n", "a"]}, "checks": [{"that": "a >"}]}), "invalid `that`"),
            (json!({"values": {"a": ["n", "a"]}, "checks": [{"that": "a", "message": "{{ a "}]}), "invalid `message`"),
            (json!({"values": {"a": ["n", "a"]}, "checks": [{"that": "a", "actual": "a |"}]}), "invalid `actual`"),
            (json!({"values": {"a": ["n", "a"]}, "checks": [{"that": "a", "id": " "}]}), "is not empty"),
            (
                json!({"values": {"a": ["n", "a"]}, "checks": [{"that": "a", "id": "x"}, {"that": "a", "id": "x"}]}),
                "two checks have the id",
            ),
            (json!({"values": {"a": ["n", "a"]}, "checks": [{"that": "a", "severity": "error"}]}), "unknown field"),
            (json!({"values": {"a": ["n", "a"]}, "checks": [{"id": "x"}]}), "missing field"),
        ] {
            let error = node(config.clone()).err().unwrap_or_else(|| panic!("accepted {config}"));
            assert!(error.to_string().contains(says), "{config}: {error}");
        }
    }
}
