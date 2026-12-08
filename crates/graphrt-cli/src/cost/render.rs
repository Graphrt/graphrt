//! How an estimate and a savings report read in a terminal.

use std::fmt::Write;

use serde_json::Value;

/// `12345` as `Rp 12,345`.
pub fn rupiah(amount: u64) -> String {
    let digits = amount.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    format!("Rp {out}")
}

/// Millionths of a dollar as `$0.0123`.
pub fn dollars(usd_micro: u64) -> String {
    let whole = usd_micro / 1_000_000;
    let frac = usd_micro % 1_000_000;
    // Four decimals, rounded up so a tiny cost never shows as $0.0000.
    let cents = frac.div_ceil(100);
    if cents >= 10_000 { format!("${}.0000", whole + 1) } else { format!("${whole}.{cents:04}") }
}

fn amount(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// `Rp 20 - Rp 120 (expected Rp 45, $0.0012 - $0.0075)` for a `{low, expected, high}` of money.
pub fn span(v: &Value) -> String {
    let get = |end: &str| v.get(end).cloned().unwrap_or(Value::Null);
    let (low, exp, high) = (get("low"), get("expected"), get("high"));
    format!(
        "{} - {} (expected {}; {} - {})",
        rupiah(amount(&low, "idr")),
        rupiah(amount(&high, "idr")),
        rupiah(amount(&exp, "idr")),
        dollars(amount(&low, "usd_micro")),
        dollars(amount(&high, "usd_micro")),
    )
}

/// The text of a router estimate answer.
pub fn estimate(title: &str, answer: &Value, skipped: &[String]) -> String {
    let mut out = String::new();
    let basis = answer.get("basis").and_then(Value::as_str).unwrap_or("?");
    let source = if basis == "recording" { "the tokens of the recording" } else { "the workflow's model nodes" };
    let _ = writeln!(out, "estimated cost of {title}, from {source}");
    for call in answer.get("calls").and_then(Value::as_array).into_iter().flatten() {
        let node = call.get("node").and_then(Value::as_str).unwrap_or("?");
        let model = call.get("model").and_then(Value::as_str).unwrap_or("?");
        let count = amount(call, "count");
        let times = if count > 1 { format!(" x{count}") } else { String::new() };
        let cost = call.get("cost").map(span).unwrap_or_default();
        let _ = writeln!(out, "  {node:<20} {model:<26}{times:<6} {cost}");
    }
    let total = answer.get("total").map(span).unwrap_or_default();
    let _ = writeln!(out, "total: {total}");
    if !skipped.is_empty() {
        let _ = writeln!(out, "not priced (the model is a variable): {}", skipped.join(", "));
    }
    if basis != "recording" {
        let _ = writeln!(
            out,
            "note: the prompt text of variables is not counted and an agent is counted at its max_iterations; \
             a recording (`--recording FILE`) gives a better figure"
        );
    }
    let _ = writeln!(out, "note: an estimate at the router's price table; the charge follows billing's price book");
    out
}

/// The text of a router plan answer, before anything runs.
pub fn plan(answer: &Value) -> String {
    let mut out = String::new();
    let calls = amount(answer, "model_calls");
    let run = answer.get("run_cost").map(span).unwrap_or_default();
    let _ = writeln!(out, "the recorded run: {calls} model call(s), {run}");
    for c in answer.get("candidates").and_then(Value::as_array).into_iter().flatten() {
        let model = c.get("model").and_then(Value::as_str).unwrap_or("?");
        let selected = c.get("selected").and_then(Value::as_bool).unwrap_or(false);
        let test = c.get("test_cost").map(span).unwrap_or_default();
        let saving = c.pointer("/saving_per_run_if_equivalent/idr").and_then(Value::as_u64).unwrap_or(0);
        let state = if selected {
            "try".to_owned()
        } else {
            format!("skip: {}", c.get("skipped").and_then(Value::as_str).unwrap_or("not selected"))
        };
        let _ = writeln!(
            out,
            "  {model:<26} {} call(s)  test {test}  would save up to {} per run  [{state}]",
            amount(c, "calls"),
            rupiah(saving)
        );
    }
    let total = answer.get("test_cost").map(span).unwrap_or_default();
    let budget = amount(answer, "budget_idr");
    let _ = writeln!(out, "the test: {total}, limit {} at the high end", rupiah(budget));
    out
}

/// What judging the doubtful answers would cost, shown before any model is called.
pub fn judge_plan(plan: &Value, will_run: bool) -> String {
    let model = plan.get("model").and_then(Value::as_str).unwrap_or("?");
    let pairs = plan.get("pairs").and_then(Value::as_array).map_or(0, Vec::len);
    let skipped = amount(plan, "skipped");
    let cost = plan.get("cost").map(span).unwrap_or_default();
    let limit = rupiah(amount(plan, "max_cost_idr"));
    let mut out = format!(
        "{pairs} answer(s) the local check could not decide; judging them with {model} costs {cost}, limit {limit}\n"
    );
    if skipped > 0 {
        out.push_str(&format!("{skipped} more would pass the limit and stay undecided\n"));
    }
    if !will_run {
        out.push_str("not judged: add --judge to settle them with that model\n");
    }
    out
}

/// The text of the router's advice.
pub fn advice(answer: &Value) -> String {
    let mut out = String::new();
    for node in answer.get("nodes").and_then(Value::as_array).into_iter().flatten() {
        let summary = node.get("summary").and_then(Value::as_str).unwrap_or("?");
        let action = node.get("action").and_then(Value::as_str).unwrap_or("keep");
        let mark = if action == "switch" { "switch" } else { "keep  " };
        let _ = writeln!(out, "{mark} {summary}");
        for r in node.get("results").and_then(Value::as_array).into_iter().flatten() {
            let model = r.get("model").and_then(Value::as_str).unwrap_or("?");
            let verdict = r.get("verdict").and_then(Value::as_str).unwrap_or("?");
            let reasons: Vec<&str> =
                r.get("reasons").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
            let why = if reasons.is_empty() { String::new() } else { format!(": {}", reasons.join("; ")) };
            let judged = if r.get("judged").and_then(Value::as_bool).unwrap_or(false) { " (judged)" } else { "" };
            let _ = writeln!(out, "         {model}: {verdict}{judged}{why}");
        }
        if let Some(rule) = node.pointer("/apply/routing_rule") {
            let hint = rule.get("hint").and_then(Value::as_str).unwrap_or("?");
            let tier = rule.get("tier").and_then(Value::as_str).unwrap_or("?");
            let _ = writeln!(
                out,
                "         routing rule: task hint `{hint}` -> tier `{tier}` (see --json for the config patch)"
            );
        }
    }
    let saving = answer.pointer("/saving_per_run/idr").and_then(Value::as_u64).unwrap_or(0);
    let _ = writeln!(out, "all switches together save {} per run, on this recording", rupiah(saving));
    let _ = writeln!(
        out,
        "note: checked with no model (tool calls, numbers, structure, names, wording); `uncertain` never becomes a switch"
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rupiah_groups_thousands() {
        assert_eq!(rupiah(0), "Rp 0");
        assert_eq!(rupiah(999), "Rp 999");
        assert_eq!(rupiah(1_000), "Rp 1,000");
        assert_eq!(rupiah(12_345_678), "Rp 12,345,678");
    }

    #[test]
    fn dollars_never_round_a_cost_down_to_zero() {
        assert_eq!(dollars(0), "$0.0000");
        assert_eq!(dollars(1), "$0.0001");
        assert_eq!(dollars(12_300), "$0.0123");
        assert_eq!(dollars(999_999), "$1.0000");
        assert_eq!(dollars(2_500_000), "$2.5000");
    }
}
