//! `numbers`: the output states the numbers of a reference text.
//!
//! Numbers are read and matched as `grounding.check: numbers` reads them
//! ([`graphrt_core::grounding::compare_numbers`]): rounding both ways (`13.2%` matches
//! `13.19%` and the other way round), notations (`1.234.567` = `1,234,567`), multipliers
//! (`15k`, `1.2 million`), percentages. The score is the share of the reference's numbers the
//! output states (1 when the reference has none), each reference number counted once. It
//! passes at `threshold` (default 1: every number of the reference). The reason names the
//! reference numbers the output misses and the output numbers the reference does not hold.

use graphrt_core::grounding::compare_numbers;
use graphrt_core::grounding::figures::{NumberRules, Tolerance};
use serde_json::Value as Json;

use super::text::{as_text, missing};
use super::{AssertionRegistry, Outcome, only_keys, sync_assertion, transform_of};
use crate::config::AssertionSpec;
use crate::error::EvalError;

pub(super) fn register(registry: &mut AssertionRegistry) {
    registry.register("numbers", numbers);
}

/// The reference text: a text, a number, or a list of them (one text per line).
fn reference_of(value: Option<&Json>) -> Result<String, EvalError> {
    let item = |value: &Json| match value {
        Json::String(text) => Ok(text.clone()),
        Json::Number(number) => Ok(number.to_string()),
        _ => Err(EvalError::invalid("`value` must be a text or a list of texts")),
    };
    match value {
        None | Some(Json::Null) => Err(EvalError::invalid("`value` (the reference text) is required")),
        Some(Json::Array(items)) => Ok(items.iter().map(item).collect::<Result<Vec<_>, _>>()?.join("\n")),
        Some(other) => item(other),
    }
}

fn rules_of(spec: &AssertionSpec) -> Result<NumberRules, EvalError> {
    let tolerance = match spec.config.get("tolerance") {
        None => Tolerance::Rounding,
        Some(Json::String(name)) if name == "rounding" => Tolerance::Rounding,
        Some(Json::String(name)) if name == "exact" => Tolerance::Exact,
        Some(_) => return Err(EvalError::invalid("`tolerance` must be `rounding` or `exact`")),
    };
    let ratios_as_percent = match spec.config.get("ratios_as_percent") {
        None => false,
        Some(Json::Bool(flag)) => *flag,
        Some(_) => return Err(EvalError::invalid("`ratios_as_percent` must be true or false")),
    };
    Ok(NumberRules { tolerance, ratios_as_percent })
}

fn numbers(spec: &AssertionSpec) -> Result<Box<dyn super::Assertion>, EvalError> {
    only_keys(spec, &["tolerance", "ratios_as_percent"])?;
    let reference = reference_of(spec.value.as_ref())?;
    let rules = rules_of(spec)?;
    let threshold = spec.threshold.unwrap_or(1.0);
    if !(0.0..=1.0).contains(&threshold) {
        return Err(EvalError::invalid("`threshold` must be between 0 and 1"));
    }
    let transform = transform_of(spec)?;
    Ok(sync_assertion("numbers", move |ctx| {
        let Some(subject) = ctx.subject(transform.as_ref()) else { return missing(transform.as_ref()) };
        let found = compare_numbers(&as_text(&subject), &reference, rules);
        let total = found.reference_count();
        let score = if total == 0 { 1.0 } else { found.both_count() as f64 / total as f64 };
        let pass = score + 1e-9 >= threshold;
        let mut reason = if total == 0 {
            "the reference has no numbers".to_owned()
        } else {
            format!("states {} of the {total} numbers of the reference", found.both_count())
        };
        if !found.reference_only.is_empty() {
            reason.push_str(&format!("; missing: {}", found.reference_only.join(", ")));
        }
        if !found.text_only.is_empty() {
            reason.push_str(&format!("; not in the reference: {}", found.text_only.join(", ")));
        }
        Outcome::graded(pass, score, reason)
    }))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::test_support::*;
    use crate::capture::RunCapture;

    const REFERENCE: &str = "North: revenue 1,234,567, growth 13.19%, orders 1520. South: 410,000.";

    #[test]
    fn every_reference_number_stated_passes() {
        let result = eval(
            json!({"type": "numbers", "value": REFERENCE}),
            &answered("North made 1.2 million (up 13.2%) on 1,520 orders. South made 410k."),
        );
        assert!(result.pass && result.score == 1.0, "{result:?}");
        assert_eq!(result.reason, "states 4 of the 4 numbers of the reference");
    }

    #[test]
    fn missing_and_extra_numbers_are_named() {
        let answer = answered("North made 1.2 million on 1,520 orders. East made 95k.");
        let result = eval(json!({"type": "numbers", "value": REFERENCE}), &answer);
        assert!(!result.pass && result.score == 0.5, "{result:?}");
        assert_eq!(
            result.reason,
            "states 2 of the 4 numbers of the reference; missing: 13.19%, 410,000; not in the reference: 95k"
        );
        let lenient = eval(json!({"type": "numbers", "value": REFERENCE, "threshold": 0.5}), &answer);
        assert!(lenient.pass && lenient.score == 0.5, "{lenient:?}");
        let negated = eval(json!({"type": "not-numbers", "value": REFERENCE}), &answer);
        assert!(negated.pass && negated.score == 0.5, "{negated:?}");
    }

    #[test]
    fn options_and_values() {
        let answer = answered("Conversion was 13.2%.");
        let exact = eval(json!({"type": "numbers", "value": "13.19%", "tolerance": "exact"}), &answer);
        assert!(!exact.pass, "{exact:?}");
        assert!(!eval(json!({"type": "numbers", "value": "0.1319"}), &answer).pass);
        assert!(eval(json!({"type": "numbers", "value": "0.1319", "ratios_as_percent": true}), &answer).pass);
        // A list of texts, and a reference without numbers.
        assert!(eval(json!({"type": "numbers", "value": ["Conversion", "13.2 percent"]}), &answer).pass);
        let none = eval(json!({"type": "numbers", "value": "No figures."}), &answer);
        assert!(none.pass && none.score == 1.0 && none.reason.contains("no numbers"), "{none:?}");
        // A field of the outputs.
        let mut capture = RunCapture::default();
        capture.outputs.insert("summary".into(), json!("Orders: 1,520."));
        let field = eval(json!({"type": "numbers", "value": "1520 orders", "transform": "outputs.summary"}), &capture);
        assert!(field.pass, "{field:?}");
    }

    #[test]
    fn invalid_specs_are_refused() {
        let answer = answered("x");
        assert!(try_eval(json!({"type": "numbers"}), &answer).is_err());
        assert!(try_eval(json!({"type": "numbers", "value": {"a": 1}}), &answer).is_err());
        assert!(try_eval(json!({"type": "numbers", "value": "1", "tolerance": "loose"}), &answer).is_err());
        assert!(try_eval(json!({"type": "numbers", "value": "1", "ratios_as_percent": "yes"}), &answer).is_err());
        assert!(try_eval(json!({"type": "numbers", "value": "1", "threshold": 2}), &answer).is_err());
        assert!(try_eval(json!({"type": "numbers", "value": "1", "k": 3}), &answer).is_err());
    }
}
