//! `graphrt trace`: where a figure of a report came from, read from the provenance file a run
//! wrote (`graphrt run --provenance-out`).

use std::io::Write;

use graphrt_core::provenance::{facts_of_figure, render_fact, render_report};

use crate::args::TraceArgs;
use crate::error::{CliError, EXIT_OK};

/// Execute `graphrt trace`.
pub fn trace(args: &TraceArgs) -> Result<u8, CliError> {
    let text = std::fs::read_to_string(&args.file)
        .map_err(|e| CliError::usage(format!("cannot read {}: {e}", args.file.display())))?;
    let trace: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| CliError::usage(format!("{} is not a provenance file: {e}", args.file.display())))?;
    if trace.get("facts").is_none() {
        return Err(CliError::usage(format!("{} is not a provenance file: it has no `facts`", args.file.display())));
    }
    let report = if args.json {
        format!("{}\n", serde_json::to_string_pretty(&trace).map_err(|e| CliError::failed(e.to_string()))?)
    } else if let Some(id) = &args.id {
        render_fact(&trace, id).ok_or_else(|| CliError::usage(format!("no fact `{id}` in {}", args.file.display())))?
    } else if let Some(figure) = &args.number {
        let found = facts_of_figure(&trace, figure);
        if found.is_empty() {
            return Err(CliError::usage(format!(
                "no fact holds {figure}: the figure has no source in {}",
                args.file.display()
            )));
        }
        found
            .iter()
            .filter_map(|fact| fact["id"].as_str().and_then(|id| render_fact(&trace, id)))
            .collect::<Vec<_>>()
            .join("")
    } else {
        render_report(&trace)
    };
    std::io::stdout().lock().write_all(report.as_bytes()).map_err(|e| CliError::failed(e.to_string()))?;
    Ok(EXIT_OK)
}
