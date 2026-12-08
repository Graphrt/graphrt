//! `graphrt estimate`, `graphrt savings` and `graphrt run --estimate`.
//!
//! What a run costs, before it runs, and which model nodes a cheaper model can serve as well.
//! The prices and the judgement come from a graphrt-router (its `/v1/estimate` and
//! `/v1/savings/*` calls, read only); this side reads the workflow and the recording, runs the
//! replay on the candidates and shows the answer. See docs/cost.md.

mod declared;
mod render;
mod router;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use crate::args::{EstimateArgs, RouterArgs, RunArgs, SavingsArgs};
use crate::error::{CliError, EXIT_OK};
use router::Router;

fn print(text: &str) -> Result<(), CliError> {
    std::io::stdout().lock().write_all(text.as_bytes()).map_err(|e| CliError::failed(e.to_string()))
}

fn print_json(value: &Value) -> Result<(), CliError> {
    let text = serde_json::to_string_pretty(value).map_err(|e| CliError::failed(e.to_string()))?;
    print(&format!("{text}\n"))
}

fn read_recording(path: &Path) -> Result<String, CliError> {
    std::fs::read_to_string(path).map_err(|e| {
        CliError::usage(format!(
            "cannot read the recording {}: {e} (make one with `graphrt run --record FILE`)",
            path.display()
        ))
    })
}

/// `graphrt estimate`.
///
/// @throws CliError - unreadable files, no router, or a router that refuses.
pub async fn estimate(args: EstimateArgs) -> Result<u8, CliError> {
    estimate_workflow(&args.workflow, args.recording.as_deref(), args.model.as_deref(), &args.router, args.json).await
}

/// `graphrt run --estimate`: the estimate instead of the run. A `--replay` recording is the
/// source of the figure when there is one.
///
/// @throws CliError - as [`estimate`].
pub async fn estimate_for_run(args: &RunArgs) -> Result<u8, CliError> {
    let json = matches!(args.output, crate::args::OutputMode::Json);
    estimate_workflow(
        &args.workflow,
        args.recording.replay.as_deref(),
        args.services.model.as_deref(),
        &args.cost.router,
        json,
    )
    .await
}

async fn estimate_workflow(
    workflow: &Path,
    recording: Option<&Path>,
    model: Option<&str>,
    router: &RouterArgs,
    json_out: bool,
) -> Result<u8, CliError> {
    let mut skipped = Vec::new();
    let body = match recording {
        Some(file) => {
            let mut body = json!({"recording": read_recording(file)?});
            if let (Some(model), Some(map)) = (model, body.as_object_mut()) {
                map.insert("model".into(), json!(declared::bare(model)));
            }
            body
        }
        None => {
            let parsed = crate::setup::read_workflow(workflow)?;
            let (calls, not_priced) = declared::declared_calls(&parsed, model);
            skipped = not_priced;
            if calls.is_empty() {
                return no_model_nodes(workflow, &skipped, json_out);
            }
            json!({"calls": calls.iter().map(declared::DeclaredCall::to_json).collect::<Vec<_>>()})
        }
    };
    let answer = Router::connect(router)?.post("estimate", &body).await?;
    if json_out {
        print_json(&json!({"workflow": workflow.display().to_string(), "estimate": answer, "not_priced": skipped}))?;
    } else {
        print(&render::estimate(&workflow.display().to_string(), &answer, &skipped))?;
    }
    Ok(EXIT_OK)
}

fn no_model_nodes(workflow: &Path, skipped: &[String], json_out: bool) -> Result<u8, CliError> {
    if json_out {
        print_json(&json!({"workflow": workflow.display().to_string(), "estimate": null, "not_priced": skipped}))?;
    } else if skipped.is_empty() {
        print(&format!("{} calls no model: it costs nothing in model spend\n", workflow.display()))?;
    } else {
        print(&format!("nothing could be priced: the model of {} is a variable\n", skipped.join(", ")))?;
    }
    Ok(EXIT_OK)
}

/// The provider of the first model call of a recording, which is where the candidates go by default.
fn recorded_provider(recording: &str) -> Option<String> {
    recording.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()).find_map(|entry| {
        (entry.get("kind").and_then(Value::as_str) == Some("model"))
            .then(|| entry.get("target").and_then(Value::as_str).map(str::to_owned))
            .flatten()
    })
}

/// A directory of its own for the candidate recordings, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self, CliError> {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        let dir = std::env::temp_dir().join(format!("graphrt-savings-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&dir).map_err(|e| CliError::failed(format!("cannot create {}: {e}", dir.display())))?;
        Ok(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

/// `graphrt savings`.
///
/// Shows the plan (the candidates and what the test costs) and stops, unless `--yes`. With it,
/// replays the recording once per selected candidate and asks the router which nodes to move.
///
/// @throws CliError - unreadable files, no router, or a router that refuses.
pub async fn savings(args: SavingsArgs) -> Result<u8, CliError> {
    let original = read_recording(&args.recording)?;
    let provider = args
        .provider
        .clone()
        .or_else(|| recorded_provider(&original))
        .ok_or_else(|| CliError::usage("the recording has no model call to try a cheaper model on"))?;
    let router = Router::connect(&args.router)?;

    let mut request = json!({"recording": &original});
    if let Some(map) = request.as_object_mut() {
        if let Some(v) = args.max_test_cost_idr {
            map.insert("max_test_cost_idr".into(), json!(v));
        }
        if let Some(v) = args.max_candidates {
            map.insert("max_candidates".into(), json!(v));
        }
        if !args.candidates.is_empty() {
            map.insert("models".into(), json!(args.candidates));
        }
    }
    let plan = router.post("savings/plan", &request).await?;
    let selected: Vec<String> = plan
        .get("selected")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.as_str().map(str::to_owned))
        .collect();

    // The cost is shown before anything is spent.
    if !args.json {
        print(&render::plan(&plan))?;
    }
    if selected.is_empty() || !args.yes {
        if args.json {
            print_json(&json!({"plan": plan, "ran": false}))?;
        } else if selected.is_empty() {
            print("no cheaper model fits the limits: nothing to test\n")?;
        } else {
            print(&format!(
                "not run: add --yes to try {} on the recording ({} model calls on each, made for real through `{provider}`)\n",
                selected.join(", "),
                plan.get("model_calls").and_then(Value::as_u64).unwrap_or(0),
            ))?;
        }
        return Ok(EXIT_OK);
    }

    let scratch = Scratch::new()?;
    let mut tried = Vec::new();
    for (i, model) in selected.iter().enumerate() {
        let file = scratch.0.join(format!("candidate-{i}.jsonl"));
        std::fs::copy(&args.recording, &file)
            .map_err(|e| CliError::failed(format!("cannot copy the recording: {e}")))?;
        match replay_on(&args, &provider, model, &file) {
            Ok(()) => {
                let recording = std::fs::read_to_string(&file)
                    .map_err(|e| CliError::failed(format!("cannot read {}: {e}", file.display())))?;
                tried.push(json!({"model": model, "recording": recording}));
            }
            Err(why) => eprintln!("warning: {model} was left out: {why}"),
        }
    }
    if tried.is_empty() {
        return Err(CliError::failed("no candidate could run the workflow, so there is nothing to compare"));
    }
    let advice = router.post("savings/recommend", &json!({"original": original, "candidates": tried})).await?;
    if args.json {
        print_json(&json!({"plan": plan, "ran": true, "advice": advice}))?;
    } else {
        print(&render::advice(&advice))?;
    }
    Ok(EXIT_OK)
}

/// Run the workflow on `provider/model`, serving everything else from the recording `file`
/// and adding the new model calls to it (`--replay FILE --record-missing`).
fn replay_on(args: &SavingsArgs, provider: &str, model: &str, file: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find graphrt itself: {e}"))?;
    let mut command = Command::new(exe);
    command
        .arg("run")
        .arg(&args.workflow)
        .arg("--model")
        .arg(format!("{provider}/{model}"))
        .arg("--replay")
        .arg(file)
        .arg("--record-missing");
    for input in &args.inputs {
        command.arg("--input").arg(input);
    }
    if let Some(v) = &args.inputs_json {
        command.arg("--inputs-json").arg(v);
    }
    for (flag, value) in [("--providers", &args.providers), ("--env-file", &args.env_file), ("--mcp", &args.mcp)] {
        if let Some(path) = value {
            command.arg(flag).arg(path);
        }
    }
    let output = command.output().map_err(|e| format!("cannot start graphrt run: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let tail: Vec<&str> = stderr.lines().rev().take(3).collect();
    Err(format!("the run failed ({}): {}", output.status, tail.into_iter().rev().collect::<Vec<_>>().join(" / ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_provider_is_the_one_of_the_first_model_call() {
        let text = [
            r#"{"graphrt_recording":1}"#,
            r#"{"seq":1,"kind":"node","target":"http-request"}"#,
            r#"{"seq":2,"kind":"model","target":"openai","input":{"model":"m"}}"#,
            r#"{"seq":3,"kind":"model","target":"anthropic","input":{"model":"m"}}"#,
        ]
        .join("\n");
        assert_eq!(recorded_provider(&text).as_deref(), Some("openai"));
        assert_eq!(recorded_provider(r#"{"graphrt_recording":1}"#), None);
    }
}
