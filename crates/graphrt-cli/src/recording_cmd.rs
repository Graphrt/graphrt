//! `graphrt recording show` and `graphrt recording diff`: read recordings made by
//! `graphrt run --record` (see `docs/recording.md`).

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;

use graphrt_record::Recording;
use graphrt_record::inspect::{CallChange, Comparison, NodeComparison, NodeOverview, Overview, compare, overview};

use crate::args::RecordingCommand;
use crate::error::{CliError, EXIT_FAILED, EXIT_OK};

/// Execute `graphrt recording ...`.
///
/// @throws CliError - a usage error for a file that is missing or is not a recording.
pub fn run(command: &RecordingCommand) -> Result<u8, CliError> {
    match command {
        RecordingCommand::Show { file, json } => {
            let overview = overview(&load(file)?);
            let text = if *json { to_json(&overview)? } else { render_overview(file, &overview) };
            print(&text)?;
            Ok(EXIT_OK)
        }
        RecordingCommand::Diff { a, b, json, exit_code } => {
            let comparison = compare(&load(a)?, &load(b)?);
            let text = if *json { to_json(&comparison)? } else { render_comparison(a, b, &comparison) };
            print(&text)?;
            Ok(if *exit_code && !comparison.identical { EXIT_FAILED } else { EXIT_OK })
        }
    }
}

fn load(path: &Path) -> Result<Recording, CliError> {
    Recording::load(path).map_err(|e| CliError::usage(e.to_string()))
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<String, CliError> {
    serde_json::to_string_pretty(value)
        .map(|text| text + "\n")
        .map_err(|e| CliError::failed(format!("cannot encode the result: {e}")))
}

fn print(text: &str) -> Result<(), CliError> {
    std::io::stdout().lock().write_all(text.as_bytes()).map_err(|e| CliError::failed(e.to_string()))
}

fn render_overview(file: &Path, overview: &Overview) -> String {
    let mut out = String::new();
    let by = overview.created_by.as_deref().map_or_else(String::new, |by| format!(", written by {by}"));
    let _written = writeln!(out, "{}: {} call(s){by}", file.display(), overview.calls);
    let _written = writeln!(
        out,
        "total: {} tokens (in/out), {}",
        tokens(overview.prompt_tokens, overview.completion_tokens),
        time(overview.ms)
    );
    for node in &overview.nodes {
        out.push('\n');
        let _written = writeln!(out, "{}", node.node.as_deref().unwrap_or("(no node)"));
        let _written = writeln!(out, "  calls:  {}", calls(node));
        if !node.models.is_empty() {
            let _written = writeln!(out, "  models: {}", node.models.join(", "));
        }
        if !node.targets.is_empty() {
            let _written = writeln!(out, "  called: {}", node.targets.join(", "));
        }
        if node.prompt_tokens + node.completion_tokens > 0 {
            let _written = writeln!(out, "  tokens: {} (in/out)", tokens(node.prompt_tokens, node.completion_tokens));
        }
        let _written = writeln!(out, "  time:   {}", time(node.ms));
    }
    out
}

fn calls(node: &NodeOverview) -> String {
    node.calls.iter().map(|(kind, count)| format!("{kind} x{count}")).collect::<Vec<_>>().join(", ")
}

fn tokens(prompt: u64, completion: u64) -> String {
    format!("{prompt}/{completion}")
}

/// `120 ms`, `1.8 s`, or `-` for a recording without timings.
fn time(ms: Option<u64>) -> String {
    match ms {
        None => "-".to_owned(),
        Some(ms) if ms < 1000 => format!("{ms} ms"),
        #[allow(clippy::cast_precision_loss)]
        Some(ms) => format!("{:.1} s", ms as f64 / 1000.0),
    }
}

fn render_comparison(a: &Path, b: &Path, comparison: &Comparison) -> String {
    let mut out = String::new();
    let _written = writeln!(out, "A: {}\nB: {}", a.display(), b.display());
    if comparison.identical {
        out.push_str("\nNo node differs in what it called, the model, what it sent or what came back.\n");
    }
    for node in &comparison.nodes {
        out.push('\n');
        render_node(&mut out, node);
    }
    out
}

fn render_node(out: &mut String, node: &NodeComparison) {
    let name = node.node.as_deref().unwrap_or("(no node)");
    let (Some(a), Some(b)) = (&node.a, &node.b) else {
        let side = if node.a.is_some() { "only in A" } else { "only in B" };
        let _written = writeln!(out, "{name}: {side}");
        return;
    };
    let _written = writeln!(out, "{name}: {}", if node.same { "same" } else { "differs" });
    if a.calls != b.calls {
        let _written = writeln!(out, "  calls:  A {}, B {}", calls(a), calls(b));
    }
    if a.models != b.models {
        let _written = writeln!(out, "  models: A {}, B {}", list(&a.models), list(&b.models));
    }
    if a.targets != b.targets {
        let _written = writeln!(out, "  called: A {}, B {}", list(&a.targets), list(&b.targets));
    }
    if (a.prompt_tokens, a.completion_tokens) != (b.prompt_tokens, b.completion_tokens) {
        let _written = writeln!(
            out,
            "  tokens: A {}, B {} (in/out)",
            tokens(a.prompt_tokens, a.completion_tokens),
            tokens(b.prompt_tokens, b.completion_tokens)
        );
    }
    if a.ms.is_some() || b.ms.is_some() {
        let _written = writeln!(out, "  time:   A {}, B {}", time(a.ms), time(b.ms));
    }
    for change in &node.changes {
        render_change(out, change);
    }
}

fn list(items: &[String]) -> String {
    if items.is_empty() { "none".to_owned() } else { items.join(", ") }
}

fn render_change(out: &mut String, change: &CallChange) {
    let _written = writeln!(out, "  {} call {}:", change.kind, change.call);
    if let Some((a, b)) = &change.target {
        let _written = writeln!(out, "    target: A {a}, B {b}");
    }
    for line in &change.input {
        let _written = writeln!(out, "    input {line}");
    }
    if let Some((a, b)) = &change.answer {
        let _written = writeln!(out, "    answer A: {}", short(a));
        let _written = writeln!(out, "    answer B: {}", short(b));
    }
}

/// The start of a text, on one line.
fn short(text: &str) -> String {
    const LIMIT: usize = 200;
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= LIMIT {
        return one_line;
    }
    let mut cut: String = one_line.chars().take(LIMIT).collect();
    cut.push_str("...");
    cut
}
