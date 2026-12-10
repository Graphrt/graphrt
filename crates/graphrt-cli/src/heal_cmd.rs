//! `graphrt heal`: a proposed fix for a workflow that broke, proved against recorded runs
//! (see `docs/self-healing.md`).
//!
//! The failed run is the recording of it (`graphrt run --record`). The command runs the
//! workflow against that recording to see how it fails, asks a model for the smallest edit of
//! the YAML (only when an edit can fix that kind of failure), and runs the edited workflow
//! against the same recording and against the recordings of earlier good runs. A proposal that
//! does not pass them all is never shown. The file is written only when the person says so.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::Parser;
use futures::future::BoxFuture;
use graphrt_heal::{
    Blocker, Budget, CaseResult, Failure, HealError, Healed, Input, ModelProposer, Outcome, Proposer, Role, Sample,
    Status, Verdict, Verifier, VerifyError, classify,
};
use graphrt_record::{Kind, Recording};

use crate::args::{HealArgs, RecordingArgs, RunArgs};
use crate::error::{CliError, EXIT_FAILED, EXIT_OK};
use crate::run::{self, Observation};

/// Largest workflow file read, in bytes.
const MAX_WORKFLOW_BYTES: u64 = graphrt_heal::edit::MAX_FILE_BYTES as u64;
/// Samples of recorded data sent to the model, and the size of each and of all of them.
const MAX_SAMPLES: usize = 6;
const SAMPLE_BYTES: usize = 1500;
const SAMPLES_BYTES: usize = 6000;

/// One recorded run to prove a fix against.
#[derive(Clone, Debug)]
struct Case {
    /// The recording as the person named it.
    name: String,
    /// The file.
    recording: PathBuf,
    /// The start inputs, as a JSON object text, when the run had any.
    inputs_json: Option<String>,
    role: Role,
}

/// Execute `graphrt heal`.
pub async fn heal(args: HealArgs) -> Result<u8, CliError> {
    // A `code` node is a pure function of what it reads: an edit of it is proved by running it on
    // the data the recording served, not by serving its recorded answer.
    crate::recording::run_for_real(&["code"]);
    let workflow_text = read_workflow(&args.workflow)?;
    let failed = failed_case(&args)?;
    let mut cases = vec![failed.clone()];
    for file in &args.also {
        cases.push(earlier_case(file)?);
    }
    let scratch = Scratch::new()?;
    let runner = Runner { args: &args, scratch: &scratch };

    // How does the workflow fail with the recording of the failed run today?
    let baseline = runner.run(&args.workflow, &failed, false).await?;
    let Some(failure) = failure_of(&baseline, &workflow_text) else {
        return nothing_to_heal(&args, &failed, &baseline);
    };

    let samples = samples_of(&failed.recording, &failure.node_id);
    if let Verdict::NotHealable(blocker) = classify(&failure) {
        return report_not_healable(&args, &failure, blocker);
    }

    let verifier = ReplayVerifier { runner: &runner, cases: &cases };
    let proposer = proposer_for(&args).await?;
    let input =
        Input { path: file_name(&args.workflow), workflow: workflow_text.clone(), failure: failure.clone(), samples };
    let budget = Budget { max_rounds: args.max_rounds.max(1), max_tokens: token_budget(&args).await? };
    let outcome = graphrt_heal::heal(&input, proposer.as_ref(), &verifier, budget).await.map_err(|e| match e {
        HealError::Propose(error) => CliError::failed(error.to_string()),
        HealError::Verify(error) => CliError::failed(error.to_string()),
    })?;
    match outcome {
        Outcome::NotHealable(blocker) => report_not_healable(&args, &failure, blocker),
        Outcome::GaveUp { rounds, tokens, stopped, rejected } => {
            report_gave_up(&args, &failure, rounds, tokens, &stopped, &rejected)
        }
        Outcome::Healed(healed) => finish_healed(&args, &failure, &workflow_text, &healed).await,
    }
}

// ---- reading what the person gave ----

fn read_workflow(path: &Path) -> Result<String, CliError> {
    let size =
        std::fs::metadata(path).map_err(|e| CliError::usage(format!("cannot read {}: {e}", path.display())))?.len();
    if size > MAX_WORKFLOW_BYTES {
        return Err(CliError::usage(format!("{} is larger than {MAX_WORKFLOW_BYTES} bytes", path.display())));
    }
    std::fs::read_to_string(path).map_err(|e| CliError::usage(format!("cannot read {}: {e}", path.display())))
}

fn file_name(path: &Path) -> String {
    path.file_name().and_then(|name| name.to_str()).unwrap_or("workflow.yaml").to_owned()
}

/// The recording of the failed run: `--recording`, or `recording.file` of the project config.
fn failed_case(args: &HealArgs) -> Result<Case, CliError> {
    let recording = match &args.recording {
        Some(file) => file.clone(),
        None => project_recording(args)?.ok_or_else(|| {
            CliError::usage(
                "the failed run is its recording: pass `--recording FILE` (written by `graphrt run --record FILE`), \
                 or set `recording.file` in the project config",
            )
        })?,
    };
    if !recording.is_file() {
        return Err(CliError::usage(format!(
            "no recording at {}. Record the failing run with `graphrt run {} --record {}`",
            recording.display(),
            args.workflow.display(),
            recording.display()
        )));
    }
    Ok(Case { name: file_name(&recording), recording, inputs_json: own_inputs(args)?, role: Role::Failed })
}

#[cfg(feature = "project")]
fn project_recording(args: &HealArgs) -> Result<Option<PathBuf>, CliError> {
    let Some(project) = crate::project::find(&args.workflow, &args.project.lookup())? else { return Ok(None) };
    let name = args.workflow.file_stem().and_then(|s| s.to_str()).unwrap_or("workflow");
    let planned = crate::recording::plan(&RecordingArgs::default(), project.recording.as_ref(), name)?;
    Ok(planned.map(|config| config.file))
}

#[cfg(not(feature = "project"))]
fn project_recording(_args: &HealArgs) -> Result<Option<PathBuf>, CliError> {
    Ok(None)
}

/// The start inputs of the failed run as one JSON object text.
fn own_inputs(args: &HealArgs) -> Result<Option<String>, CliError> {
    let mut inputs = serde_json::Map::new();
    if let Some(source) = &args.inputs_json {
        for (key, value) in crate::setup::read_inputs_json(source)? {
            inputs.insert(key, value.to_json());
        }
    }
    for raw in &args.inputs {
        let (key, value) = crate::setup::parse_assignment(raw)?;
        inputs.insert(key, value.to_json());
    }
    Ok((!inputs.is_empty()).then(|| serde_json::Value::Object(inputs).to_string()))
}

/// An earlier good run: its recording and, next to it, `FILE.inputs.json`.
fn earlier_case(file: &Path) -> Result<Case, CliError> {
    if !file.is_file() {
        return Err(CliError::usage(format!("no recording at {} (`--also`)", file.display())));
    }
    let inputs_file = file.with_extension("inputs.json");
    let inputs_json = if inputs_file.is_file() {
        let text = std::fs::read_to_string(&inputs_file)
            .map_err(|e| CliError::usage(format!("cannot read {}: {e}", inputs_file.display())))?;
        serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&text)
            .map_err(|e| CliError::usage(format!("{} is not a JSON object: {e}", inputs_file.display())))?;
        Some(text.trim().to_owned())
    } else {
        None
    };
    Ok(Case { name: file_name(file), recording: file.to_owned(), inputs_json, role: Role::Previous })
}

// ---- running the workflow against recordings ----

/// A folder for the copies of recordings and the edited workflow, removed at the end.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Result<Self, CliError> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("graphrt-heal-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| CliError::failed(format!("cannot create {}: {e}", dir.display())))?;
        Ok(Self { dir })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A workflow file the edited text is written to, next to the original so that what the
/// workflow reads relative to its folder (plugins, files, the project config) is found.
struct Sibling {
    path: PathBuf,
}

impl Sibling {
    fn write(original: &Path, text: &str, round: u64) -> Result<Self, CliError> {
        let folder = original.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let extension = original.extension().and_then(|e| e.to_str()).unwrap_or("yaml");
        let stem = original.file_stem().and_then(|s| s.to_str()).unwrap_or("workflow");
        let path = folder.join(format!(".{stem}.heal-{}-{round}.{extension}", std::process::id()));
        std::fs::write(&path, text).map_err(|e| CliError::failed(format!("cannot write {}: {e}", path.display())))?;
        Ok(Self { path })
    }
}

impl Drop for Sibling {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Debug, Parser)]
struct RunShell {
    #[command(flatten)]
    run: RunArgs,
}

struct Runner<'a> {
    args: &'a HealArgs,
    scratch: &'a Scratch,
}

impl Runner<'_> {
    /// Run `workflow` against `case`, printing nothing. `live`: the calls the recording does not
    /// have are made for real, on a copy of the recording.
    async fn run(&self, workflow: &Path, case: &Case, live: bool) -> Result<Observation, CliError> {
        let copy = self.scratch.path(&format!("{}-{}.jsonl", std::process::id(), case.name.replace(['/', '\\'], "_")));
        std::fs::copy(&case.recording, &copy)
            .map_err(|e| CliError::failed(format!("cannot copy {}: {e}", case.recording.display())))?;
        let snapshot = self.scratch.path("paused.snapshot.json");
        let mut argv: Vec<String> = vec![
            "graphrt-heal".into(),
            workflow.display().to_string(),
            "--replay".into(),
            copy.display().to_string(),
            "--snapshot-out".into(),
            snapshot.display().to_string(),
        ];
        if live {
            argv.push("--record-missing".into());
        }
        let shell = RunShell::try_parse_from(argv).map_err(|e| CliError::failed(e.to_string()))?;
        let mut run_args = shell.run;
        run_args.services = self.args.services.clone();
        run_args.project = self.args.project.clone();
        run_args.sys.clone_from(&self.args.sys);
        run_args.inputs_json.clone_from(&case.inputs_json);
        // The inputs of the failed run are in `inputs_json` already, `--input` is folded into it.
        run_args.inputs = Vec::new();
        run::observe(run_args).await
    }
}

/// Runs an edited workflow against every case.
struct ReplayVerifier<'a> {
    runner: &'a Runner<'a>,
    cases: &'a [Case],
}

impl Verifier for ReplayVerifier<'_> {
    fn verify<'a>(&'a self, workflow: &'a str) -> BoxFuture<'a, Result<Vec<CaseResult>, VerifyError>> {
        Box::pin(async move {
            let round =
                u64::try_from(self.runner.scratch.dir.read_dir().map(Iterator::count).unwrap_or(0)).unwrap_or(0);
            let sibling =
                Sibling::write(&self.runner.args.workflow, workflow, round).map_err(|e| VerifyError(e.to_string()))?;
            let mut results = Vec::with_capacity(self.cases.len());
            for case in self.cases {
                let live = self.runner.args.live && case.role == Role::Failed;
                let observation =
                    self.runner.run(&sibling.path, case, live).await.map_err(|e| VerifyError(e.to_string()))?;
                results.push(CaseResult { case: case.name.clone(), role: case.role, status: status_of(&observation) });
            }
            Ok(results)
        })
    }
}

/// How a run that was replayed went.
fn status_of(observation: &Observation) -> Status {
    if let Some(miss) = observation.misses.first() {
        let first_line = miss.lines().next().unwrap_or(miss);
        return Status::Unproven { reason: first_line.to_owned() };
    }
    match observation.code {
        EXIT_OK => Status::Passed,
        crate::error::EXIT_PAUSED => {
            Status::Unproven { reason: "the run waits for a person, so it cannot be followed to its end".to_owned() }
        }
        _ => {
            let failure = observation.failures.iter().find(|failure| !failure.handled);
            Status::Failed {
                node: failure.map(|f| f.node_id.clone()).unwrap_or_default(),
                error: failure
                    .map(|f| format!("{}: {}", f.kind, f.message))
                    .or_else(|| observation.error.clone())
                    .unwrap_or_else(|| "the run failed".to_owned()),
            }
        }
    }
}

/// The node a run failed at, with its error.
fn failure_of(observation: &Observation, workflow: &str) -> Option<Failure> {
    if observation.code == EXIT_OK && observation.misses.is_empty() {
        return None;
    }
    let failure = observation.failures.iter().find(|failure| !failure.handled)?;
    Some(Failure {
        node_id: failure.node_id.clone(),
        node_type: graphrt_heal::guard::node_type_of(workflow, &failure.node_id).unwrap_or_default(),
        kind: failure.kind.clone(),
        message: failure.message.clone(),
    })
}

// ---- what the model is shown ----

/// The data the failed run saw, from its recording: outputs of recorded nodes and tools,
/// clipped, the last ones before the failure.
fn samples_of(recording: &Path, failed_node: &str) -> Vec<Sample> {
    let Ok(recording) = Recording::load(recording) else { return Vec::new() };
    let mut samples: Vec<Sample> = recording
        .entries
        .iter()
        .filter(|entry| matches!(entry.kind, Kind::Node | Kind::Tool))
        .filter(|entry| entry.node.as_deref() != Some(failed_node) || entry.error.is_none())
        .filter_map(|entry| {
            let output = entry.output.as_ref()?;
            let data = output.get("outputs").unwrap_or(output);
            let node = entry.node.clone().unwrap_or_else(|| entry.target.clone());
            Some(Sample { node, data: clip_json(data).to_string() })
        })
        .collect();
    let skipped = samples.len().saturating_sub(MAX_SAMPLES);
    samples.drain(..skipped);
    let mut total = 0;
    samples.retain(|sample| {
        total += sample.data.len();
        total <= SAMPLES_BYTES
    });
    samples
}

/// A sample of `value`: the first items of lists, the start of long texts.
fn clip_json(value: &serde_json::Value) -> serde_json::Value {
    fn clip(value: &serde_json::Value, depth: usize) -> serde_json::Value {
        use serde_json::Value;
        match value {
            Value::String(text) if text.chars().count() > 160 => {
                Value::String(format!("{}...", text.chars().take(160).collect::<String>()))
            }
            Value::Array(items) if depth < 6 => {
                Value::Array(items.iter().take(3).map(|item| clip(item, depth + 1)).collect())
            }
            Value::Object(map) if depth < 6 => {
                Value::Object(map.iter().take(40).map(|(key, item)| (key.clone(), clip(item, depth + 1))).collect())
            }
            other => other.clone(),
        }
    }
    let clipped = clip(value, 0);
    let text = clipped.to_string();
    if text.len() > SAMPLE_BYTES {
        serde_json::Value::String(format!("{}...", text.chars().take(SAMPLE_BYTES).collect::<String>()))
    } else {
        clipped
    }
}

/// The model that proposes: `--propose-model provider/name`.
async fn proposer_for(args: &HealArgs) -> Result<Box<dyn Proposer>, CliError> {
    let model = args.propose_model.as_deref().ok_or_else(|| {
        CliError::usage(
            "an edit can fix this failure, and a model proposes it: pass `--propose-model provider/name` (a cheap model is enough)",
        )
    })?;
    let (provider, name) = crate::setup::parse_model_override(model)?;
    #[allow(unused_mut)]
    let mut services = args.services.clone();
    #[cfg(feature = "project")]
    if let Some(project) = crate::project::find(&args.workflow, &args.project.lookup())? {
        project.apply(&mut services);
    }
    let options = run::service_options(&services)?;
    let registry = crate::setup::services(&options, graphrt_core::tool::ToolRegistry::new()).await?;
    let models = registry
        .get::<graphrt_llm::ModelRegistry>()
        .ok_or_else(|| CliError::failed("no model providers are configured (see --providers)"))?;
    let chat = models.get(&provider).map_err(|error| CliError::usage(error.to_string()))?;
    let text_model = graphrt_llm::text_model::ChatTextModel::new(chat, name);
    Ok(Box::new(ModelProposer::new(Arc::new(text_model))))
}

/// Tokens of the healing when nothing else says.
const DEFAULT_MAX_TOKENS: u64 = 40_000;

/// The tokens the proposer may use: `--max-tokens`, what `--max-cost-idr` buys at the router's
/// price, the smaller of both, or the default.
///
/// @throws CliError - the router cannot price the proposer's model.
#[cfg(feature = "cost")]
async fn token_budget(args: &HealArgs) -> Result<u64, CliError> {
    let Some(max_idr) = args.max_cost_idr else { return Ok(args.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS)) };
    let model = args.propose_model.as_deref().unwrap_or_default();
    let per_million = crate::cost::idr_per_million_tokens(&args.router, model).await?;
    let bought = tokens_for(max_idr, per_million);
    let tokens = args.max_tokens.map_or(bought, |limit| limit.min(bought));
    if !args.json {
        eprintln!(
            "cost limit {}: about {tokens} tokens of {model} (at most {} per million tokens at the router's price)",
            crate::cost::rupiah(max_idr),
            crate::cost::rupiah(per_million)
        );
    }
    if tokens == 0 {
        return Err(CliError::usage(format!(
            "{} buys no token of {model}: raise --max-cost-idr",
            crate::cost::rupiah(max_idr)
        )));
    }
    Ok(tokens)
}

#[cfg(not(feature = "cost"))]
async fn token_budget(args: &HealArgs) -> Result<u64, CliError> {
    Ok(args.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS))
}

/// Whole tokens that `max_idr` rupiah buy at `per_million` rupiah per million tokens (rounded
/// down, so the limit holds).
#[cfg(feature = "cost")]
fn tokens_for(max_idr: u64, per_million: u64) -> u64 {
    if per_million == 0 {
        return u64::MAX;
    }
    u64::try_from(u128::from(max_idr) * 1_000_000 / u128::from(per_million)).unwrap_or(u64::MAX)
}

// ---- reporting ----

fn out(text: &str) -> Result<(), CliError> {
    std::io::stdout().lock().write_all(text.as_bytes()).map_err(|e| CliError::failed(format!("writing output: {e}")))
}

fn failure_json(failure: &Failure) -> serde_json::Value {
    serde_json::json!({
        "node": failure.node_id,
        "node_type": failure.node_type,
        "kind": failure.kind,
        "message": failure.message,
    })
}

fn print_json(value: &serde_json::Value) -> Result<(), CliError> {
    let text = serde_json::to_string_pretty(value).map_err(|e| CliError::failed(e.to_string()))?;
    out(&format!("{text}\n"))
}

fn nothing_to_heal(args: &HealArgs, case: &Case, baseline: &Observation) -> Result<u8, CliError> {
    if !baseline.misses.is_empty() {
        // The workflow and the recording no longer agree, and no node reported why.
        let first = baseline.misses.first().map(String::as_str).unwrap_or_default();
        return Err(CliError::failed(format!(
            "the workflow asks for calls that {} does not have, so the failure cannot be reproduced offline.\n{first}\n\
             Record the failing run again with `graphrt run {} --record {}`.",
            case.name,
            args.workflow.display(),
            case.recording.display()
        )));
    }
    if args.json {
        print_json(&serde_json::json!({ "status": "nothing_to_heal" }))?;
    } else {
        out(&format!("Nothing to heal: the workflow finishes against {}.\n", case.name))?;
    }
    Ok(EXIT_OK)
}

fn report_not_healable(args: &HealArgs, failure: &Failure, blocker: Blocker) -> Result<u8, CliError> {
    if args.json {
        print_json(&serde_json::json!({
            "status": "not_healable",
            "failure": failure_json(failure),
            "blocker": blocker.as_str(),
            "advice": blocker.advice(),
        }))?;
    } else {
        out(&format!(
            "Node `{}` failed: {}: {}\nNo fix is proposed: {}.\n",
            failure.node_id,
            failure.kind,
            first_line(&failure.message),
            blocker.advice()
        ))?;
    }
    Ok(EXIT_FAILED)
}

fn report_gave_up(
    args: &HealArgs,
    failure: &Failure,
    rounds: u32,
    tokens: u64,
    stopped: &str,
    rejected: &[graphrt_heal::Rejected],
) -> Result<u8, CliError> {
    if args.json {
        let tried: Vec<serde_json::Value> = rejected
            .iter()
            .map(|r| serde_json::json!({ "explanation": r.explanation, "diff": r.diff, "refused": r.reason }))
            .collect();
        print_json(&serde_json::json!({
            "status": "gave_up",
            "failure": failure_json(failure),
            "rounds": rounds,
            "tokens": tokens,
            "stopped": stopped,
            "tried": tried,
        }))?;
    } else {
        let mut text = format!(
            "Node `{}` failed: {}: {}\nNo fix passed the recorded runs ({rounds} proposal(s), about {tokens} tokens; {stopped}).\n",
            failure.node_id,
            failure.kind,
            first_line(&failure.message)
        );
        for (index, attempt) in rejected.iter().enumerate() {
            text.push_str(&format!("  {}. refused: {}\n", index + 1, first_line(&attempt.reason)));
        }
        text.push_str("Nothing was changed. A person has to fix this one.\n");
        out(&text)?;
    }
    Ok(EXIT_FAILED)
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or(text)
}

async fn finish_healed(args: &HealArgs, failure: &Failure, original: &str, healed: &Healed) -> Result<u8, CliError> {
    let proved = healed.evidence.len();
    let mut applied = false;
    if !args.json {
        let mut text = format!(
            "Node `{}` ({}) failed: {}: {}\nCause: {}.\n\n{}\n\nProved against {proved} recorded run(s):\n",
            failure.node_id,
            failure.node_type,
            failure.kind,
            first_line(&failure.message),
            healed.cause,
            healed.explanation
        );
        for case in &healed.evidence {
            let role = if case.role == Role::Failed { "the failed run" } else { "an earlier good run" };
            text.push_str(&format!("  ok  {} ({role})\n", case.case));
        }
        text.push('\n');
        text.push_str(&healed.diff);
        text.push('\n');
        out(&text)?;
    }
    if args.apply || (!args.json && ask_to_apply(&args.workflow)?) {
        write_fix(&args.workflow, original, &healed.workflow)?;
        applied = true;
        if !args.json {
            out(&format!("Wrote {}.\n", args.workflow.display()))?;
        }
    } else if !args.json {
        out("Nothing was written. Apply it with `--apply`, or by hand.\n")?;
    }
    if args.json {
        let evidence: Vec<serde_json::Value> = healed
            .evidence
            .iter()
            .map(|case| serde_json::json!({ "recording": case.case, "role": role_name(case.role), "passes": case.status == Status::Passed }))
            .collect();
        print_json(&serde_json::json!({
            "status": "healed",
            "failure": failure_json(failure),
            "cause": healed.cause.as_str(),
            "explanation": healed.explanation,
            "nodes": healed.changes.nodes,
            "diff": healed.diff,
            "proved_against": evidence,
            "applied": applied,
        }))?;
    }
    if applied && args.resume {
        return continue_run(args).await;
    }
    Ok(EXIT_OK)
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Failed => "failed",
        Role::Previous => "previous",
    }
}

/// Ask on a terminal. Anywhere else the answer is no: a pipe or a CI job never applies a fix.
fn ask_to_apply(workflow: &Path) -> Result<bool, CliError> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Ok(false);
    }
    out(&format!("Write this change to {}? [y/N] ", workflow.display()))?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).map_err(|e| CliError::failed(format!("reading the answer: {e}")))?;
    Ok(matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
}

/// Write the fixed workflow, if the file is still the one the fix was made for.
fn write_fix(path: &Path, original: &str, fixed: &str) -> Result<(), CliError> {
    let current =
        std::fs::read_to_string(path).map_err(|e| CliError::failed(format!("cannot read {}: {e}", path.display())))?;
    if current != original {
        return Err(CliError::failed(format!(
            "{} changed while the fix was made. Nothing was written: run `graphrt heal` again",
            path.display()
        )));
    }
    let temporary = path.with_extension("heal-tmp");
    std::fs::write(&temporary, fixed)
        .map_err(|e| CliError::failed(format!("cannot write {}: {e}", temporary.display())))?;
    std::fs::rename(&temporary, path).map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        CliError::failed(format!("cannot replace {}: {e}", path.display()))
    })
}

/// Run the workflow again: the recording answers what it has, the rest is made for real and added.
async fn continue_run(args: &HealArgs) -> Result<u8, CliError> {
    let recording = failed_case(args)?;
    let mut argv: Vec<String> = vec![
        "graphrt-heal".into(),
        args.workflow.display().to_string(),
        "--replay".into(),
        recording.recording.display().to_string(),
        "--record-missing".into(),
    ];
    if let Some(inputs) = &recording.inputs_json {
        argv.push("--inputs-json".into());
        argv.push(inputs.clone());
    }
    let shell = RunShell::try_parse_from(argv).map_err(|e| CliError::failed(e.to_string()))?;
    let mut run_args = shell.run;
    run_args.services = args.services.clone();
    run_args.project = args.project.clone();
    run_args.sys.clone_from(&args.sys);
    eprintln!("continuing the run: what {} has is replayed, the rest is made for real", recording.name);
    run::run(run_args, None).await
}

#[cfg(all(test, feature = "cost"))]
mod tests {
    use super::*;

    #[test]
    fn rupiah_buy_whole_tokens_rounded_down() {
        assert_eq!(tokens_for(1_000, 250_000), 4_000);
        assert_eq!(tokens_for(1, 3_000_000), 0);
        assert_eq!(tokens_for(5, 0), u64::MAX);
    }
}
