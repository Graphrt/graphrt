//! `graphrt run`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::StreamExt;
use graphrt_core::engine::{ResumeFrom, RunInput};
use graphrt_core::event::PauseReason;
use graphrt_core::node::TokioClock;
#[cfg(feature = "parallel-budget")]
use graphrt_core::nodes::ITERATION_PARTIAL_PROGRESS;
use graphrt_core::response::ResponseAssembler;
use graphrt_core::{Engine, Event, Selector, Snapshot, Value};
use indexmap::IndexMap;

use crate::args::{OutputMode, RunArgs, ServiceArgs};
use crate::error::{CliError, EXIT_ABORTED, EXIT_FAILED, EXIT_OK, EXIT_PAUSED};
use crate::extensions::Extensions;
use crate::setup::{self, ServiceOptions};

/// Build [`ServiceOptions`] from flags, reading the env file if given.
pub fn service_options(args: &ServiceArgs) -> Result<ServiceOptions, CliError> {
    let env_file = match &args.env_file {
        Some(path) => setup::read_env_file(path, args.allow_shared_env_file)?,
        None => Vec::new(),
    };
    let providers = args.providers.clone().or_else(|| {
        env_file
            .iter()
            .rev()
            .find(|(k, _)| k == setup::PROVIDERS_ENV)
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var(setup::PROVIDERS_ENV).ok())
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    });
    #[cfg(feature = "bundle")]
    let bundle_env = crate::bundle_env::allowed(&args.bundle_env, &env_file);
    #[cfg(feature = "bundle")]
    let bundle_env_credentials = crate::bundle_env::allowed_credentials(&args.bundle_env_allow_credential, &env_file);
    #[cfg(feature = "bundle")]
    let refuse_bundle_prices = args.no_bundle_prices || crate::bundle_env::prices_refused(&env_file);
    Ok(ServiceOptions {
        env_file,
        allow_private_network: args.allow_private_network,
        mcp_config: args.mcp.clone(),
        providers,
        bundle_providers: None,
        allow_python_subprocess: args.allow_python_subprocess,
        model_override: args.model.clone(),
        knowledge: args.knowledge.clone(),
        files_dir: args.files_dir.clone(),
        #[cfg(feature = "files")]
        attached_files: crate::files::AttachedFiles::default(),
        #[cfg(feature = "files")]
        workspace: args.workspace.clone().map(|dir| setup::WorkspaceOptions {
            dir,
            read_only: args.workspace_read_only,
            per_user: args.workspace_per_user,
            #[cfg(feature = "image")]
            image_tools: args.image_tools,
            #[cfg(feature = "image")]
            image_model: args.image_model.clone(),
            #[cfg(feature = "documents")]
            document_tools: args.document_tools,
        }),
        plugins: crate::extensions::PluginOptions {
            allow_private_network: args.allow_private_network,
            ..args.plugins.options()
        },
        trust_keys: args.trust_key.clone(),
        #[cfg(feature = "bundle")]
        bundle_env,
        #[cfg(not(feature = "bundle"))]
        bundle_env: Vec::new(),
        #[cfg(feature = "bundle")]
        bundle_env_credentials,
        #[cfg(not(feature = "bundle"))]
        bundle_env_credentials: Vec::new(),
        #[cfg(feature = "bundle")]
        refuse_bundle_prices,
        #[cfg(not(feature = "bundle"))]
        refuse_bundle_prices: false,
        capture_content: false,
        #[cfg(feature = "record")]
        recording: None,
        skills_dir: None,
        learning_dir: None,
        #[cfg(feature = "memory")]
        memory_dir: args.memory_dir.clone(),
        #[cfg(feature = "memory")]
        memory_tenant: match &args.memory_tenant {
            Some(tenant) => {
                graphrt_memory::check_name("tenant", tenant)
                    .map_err(|e| CliError::usage(format!("--memory-tenant: {e}")))?;
                Some(tenant.clone())
            }
            None => None,
        },

        #[cfg(feature = "memory")]
        memory_embedder: args.memory_embedder.clone(),
    })
}

#[cfg(feature = "heal")]
/// A node that failed during a run that was not printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeFailure {
    /// The node.
    pub node_id: String,
    /// The error category (`http_status`, `code_error`...).
    pub kind: String,
    /// The error message.
    pub message: String,
    /// Whether the node's error strategy kept the run going.
    pub handled: bool,
}

#[cfg(feature = "heal")]
/// What a run that was not printed did (see [`observe`]).
#[derive(Debug, Default)]
pub struct Observation {
    /// The exit code `graphrt run` would end with.
    pub code: u8,
    /// Every node that failed, in order.
    pub failures: Vec<NodeFailure>,
    /// Calls a replay asked for that the recording does not have.
    pub misses: Vec<String>,
    /// Why the run itself failed, when it did.
    pub error: Option<String>,
}

#[cfg(feature = "heal")]
/// Run like `graphrt run` does, and print nothing: what the run did is returned.
///
/// Used by commands that run a workflow to learn something about it (`graphrt heal`).
pub async fn observe(mut args: RunArgs) -> Result<Observation, CliError> {
    args.output = OutputMode::Quiet;
    let mut observation = Observation::default();
    observation.code = run(args, Some(&mut observation)).await?;
    Ok(observation)
}

/// Execute `graphrt run`. Returns the process exit code.
pub async fn run(
    #[allow(unused_mut)] mut args: RunArgs,
    #[cfg(feature = "heal")] mut observation: Option<&mut Observation>,
) -> Result<u8, CliError> {
    // The cost is shown instead of the run.
    #[cfg(feature = "cost")]
    if args.cost.estimate {
        return crate::cost::estimate_for_run(&args).await;
    }
    // The project config fills what the flags left out.
    #[cfg(all(feature = "project", feature = "record"))]
    let mut project_recording = None;
    #[cfg(feature = "project")]
    if let Some(project) = crate::project::find(&args.workflow, &args.project.lookup())? {
        project.apply(&mut args.services);
        #[cfg(feature = "record")]
        {
            project_recording.clone_from(&project.recording);
        }
        #[cfg(feature = "subagents")]
        if args.workflows.is_none() && !crate::bundle_cmd::is_bundle(&args.workflow) {
            args.workflows.clone_from(&project.workflows);
        }
    }
    let mut options = service_options(&args.services)?;
    #[cfg(feature = "plugin-yank")]
    crate::plugin_guard::check_at_start(&options.plugins, options.skills_dir.as_deref(), true);
    #[cfg(feature = "plugin-env")]
    let mut extensions = Extensions::load(&options.plugins.clone().preparing_environments())?;
    #[cfg(not(feature = "plugin-env"))]
    let mut extensions = Extensions::load(&options.plugins)?;
    // Recording or replaying the run's outgoing calls: wrap the nodes before the graph is built.
    #[cfg(feature = "record")]
    let recording = {
        #[cfg(not(feature = "project"))]
        let project_recording = None;
        let name = crate::recording::name_of(&args.workflow);
        let session = crate::recording::begin(&args.recording, project_recording.as_ref(), name, &mut options)?;
        if let Some(session) = &session {
            crate::recording::instrument_registry(&mut extensions.registry, session);
        }
        session
    };
    // A bundle brings the workflows of its subagents and the budgets of its runs.
    #[cfg(feature = "bundle")]
    let mut bundled: Option<crate::bundle_cmd::BundleParts> = None;
    let graph = if crate::bundle_cmd::is_bundle(&args.workflow) {
        // A bundle runs the workflows it carries, never the host's: an agent of a
        // bundle that lists a subagent must not reach a host file of that name.
        #[cfg(feature = "subagents")]
        if args.workflows.is_some() {
            return Err(CliError::usage(
                "--workflows links workflow files to a workflow file; a bundle carries the workflows of its \
                 subagents (graphrt bundle build --workflows DIR) and runs those only",
            ));
        }
        let trust = &args.services.trust_key;
        #[cfg(all(feature = "bundle", feature = "plugin-env"))]
        extensions.add_bundle_plugins(&args.workflow, trust, &options.plugins)?;
        #[cfg(feature = "bundle")]
        {
            let parts = crate::bundle_cmd::bundle_parts(&args.workflow, &mut options, &mut extensions.registry, trust)?;
            let entry = Arc::clone(&parts.entry);
            bundled = Some(parts);
            entry
        }
        #[cfg(not(feature = "bundle"))]
        crate::bundle_cmd::bundle_graph(&args.workflow, &mut options, &mut extensions.registry, trust)?
    } else {
        setup::load_graph_with(&args.workflow, options.model_override.as_deref(), &extensions.registry)?
    };
    for warning in graph.warnings() {
        eprintln!("warning: {warning}");
    }

    let mut input = RunInput::new();
    input.inputs = collect_inputs(&args)?;
    for raw in &args.sys {
        let (k, v) = setup::parse_assignment(raw)?;
        input.sys.insert(k, v);
    }
    #[cfg(feature = "files")]
    attach_files(&args, &mut input, &mut options)?;
    // Where the workflow file is and where the run was started, for paths a
    // workflow or a plugin reads relative to them (`--sys` wins).
    for (name, dir) in run_dirs(&args.workflow) {
        input.sys.entry(name.to_owned()).or_insert_with(|| Value::from(dir.to_string_lossy().into_owned()));
    }
    // The operator names the run's user: `api/<id>` (memory, lessons), unless
    // `--sys user_source=...` says where the user comes from.
    // Never on a resume: the run keeps the source it started with.
    #[cfg(any(feature = "memory", feature = "learning"))]
    if args.resume.is_none() {
        input
            .sys
            .entry(graphrt_core::memory::USER_SOURCE_VAR.to_owned())
            .or_insert_with(|| Value::from(graphrt_core::memory::UserSource::Api.as_str()));
    }
    // A bundle's workflows get only the env the host names (`crate::bundle_env`).
    #[cfg(feature = "bundle")]
    let is_bundle = bundled.is_some();
    #[cfg(feature = "bundle")]
    let mut refused = None;
    #[cfg(feature = "bundle")]
    if is_bundle {
        let name = args.workflow.file_stem().and_then(|s| s.to_str()).unwrap_or("bundle");
        let (env, needed) = crate::bundle_env::resolve(name, &graph, &options);
        input.env = env;
        refused = needed;
    } else {
        input.env = setup::workflow_env(&graph, &options);
    }
    #[cfg(not(feature = "bundle"))]
    {
        input.env = setup::workflow_env(&graph, &options);
    }
    if let Some(path) = &args.resume {
        input.resume = Some(load_resume(path, &args.resume_input)?);
    } else if !args.resume_input.is_empty() {
        return Err(CliError::usage("`--resume-input` requires `--resume <snapshot>`"));
    }

    let telemetry = crate::otel::Telemetry::from_args(&args.services, &options.all_vars())?;
    options.capture_content = crate::otel::captures_content(telemetry.as_ref());
    #[allow(unused_mut)]
    let mut services = setup::services(&options, extensions.tools.clone()).await?;
    #[cfg(feature = "memory")]
    {
        let stem = args.workflow.file_stem().and_then(|s| s.to_str()).unwrap_or("workflow").to_owned();
        let name = graph.workflow().name.clone().unwrap_or(stem);
        setup::with_memory_defaults(&mut services, &options, &name);
    }
    #[allow(unused_mut)]
    let mut engine = Engine::new(graph.clone());
    #[cfg(feature = "bundle")]
    {
        engine = engine.with_refused_env(refused);
    }
    #[cfg(all(feature = "subagents", feature = "bundle"))]
    let carried = bundled.as_ref().map(|parts| parts.helpers.clone()).unwrap_or_default();
    #[cfg(all(feature = "subagents", not(feature = "bundle")))]
    let carried: Vec<(String, Arc<graphrt_core::Graph>)> = Vec::new();
    #[cfg(feature = "subagents")]
    let from_bundle = !carried.is_empty();
    // Without `--workflows`, the workflows it starts are the files next to it,
    // by name: only those it reaches are read.
    #[cfg(feature = "subagents")]
    let next_to_it = (args.workflows.is_none()
        && !from_bundle
        && !crate::bundle_cmd::is_bundle(&args.workflow)
        && !setup::listed(&graph).is_empty())
    .then(|| crate::diagnostics::workflow_folder(&args.workflow));
    #[cfg(feature = "subagents")]
    if args.workflows.is_some() || from_bundle || next_to_it.is_some() {
        let mut linked = indexmap::IndexMap::new();
        // The bundle's own workflows, then the files of `--workflows`.
        #[cfg(feature = "bundle")]
        let carried_count = carried.len();
        let mut found: Vec<(String, Arc<graphrt_core::Graph>)> = carried;
        if let Some(dir) = &args.workflows {
            for (name, path) in workflow_files(dir)? {
                found.push((
                    name,
                    setup::load_graph_with(&path, options.model_override.as_deref(), &extensions.registry)?,
                ));
            }
        }
        if let Some(folder) = &next_to_it {
            found.extend(setup::reachable_in(&graph, folder, options.model_override.as_deref(), &extensions.registry)?);
        }
        for (index, (name, graph)) in found.into_iter().enumerate() {
            // The bundle's own helpers come first and get only the env the host names.
            #[cfg(feature = "bundle")]
            let (env, refused) = if index < carried_count {
                crate::bundle_env::resolve(&name, &graph, &options)
            } else {
                (setup::workflow_env(&graph, &options), None)
            };
            #[cfg(not(feature = "bundle"))]
            let (env, _) = (setup::workflow_env(&graph, &options), index);
            // The run's services with the child's own memory scope (its workflow's name).
            #[allow(unused_mut)]
            let mut own = services.clone();
            // Scoped by the name it is linked under, as `graphrt serve` does.
            #[cfg(feature = "memory")]
            setup::with_memory_defaults(&mut own, &options, &name);
            let link = graphrt_core::engine::LinkedWorkflow::new(graph).with_env(env).with_services(Arc::new(own));
            #[cfg(feature = "bundle")]
            let link = link.with_refused_env(refused);
            if linked.insert(name.clone(), link).is_some() {
                return Err(CliError::usage(format!("--workflows: two workflows are named `{name}`")));
            }
        }
        // Only what the run can reach is linked: every linked workflow is in the
        // fingerprint, and a change to an unrelated file must not refuse a resume.
        let reached = check_listed(&graph, &linked, from_bundle)?;
        linked.retain(|name, _| reached.contains(name));
        engine = engine.with_linked(linked);
    }
    #[cfg(feature = "subagents")]
    if args.workflows.is_none()
        && !from_bundle
        && crate::bundle_cmd::is_bundle(&args.workflow)
        && let Some(name) = setup::listed(&graph).first()
    {
        return Err(CliError::invalid(format!(
            "the workflow starts workflow `{name}`, which the bundle does not carry: build it again with \
             `graphrt bundle build --workflows DIR`"
        )));
    }
    #[cfg(not(feature = "bundle"))]
    let engine =
        engine.with_services(services).with_clock(Arc::new(TokioClock)).with_limits(setup::limits(&args.services));
    // A bundle's budgets: the lower of the host's and its own.
    #[cfg(feature = "bundle")]
    let engine = {
        let host = setup::limits(&args.services);
        let limits = bundled.as_ref().map_or_else(|| host.clone(), |parts| parts.budgets.over(&host));
        engine.with_services(services).with_clock(Arc::new(TokioClock)).with_limits(limits)
    };

    let mut assembler = ResponseAssembler::new(&graph);
    if let Some(resume) = &input.resume {
        // Nodes that finished before the pause will not re-run; seed their values.
        assembler = assembler.resume_from(&resume.snapshot.root);
    }
    for (k, v) in &input.sys {
        assembler = assembler.with_value(&Selector::of("sys", k), v.clone());
    }

    let context = run_context(&args)?;
    let mut tracer = crate::otel::tracer_for(telemetry.as_ref(), &graph, None, &context);
    let mut stream = engine.run(input);
    #[cfg(feature = "telemetry")]
    crate::telemetry::count_run();
    let handle = stream.handle();
    let interrupt = graphrt_core::task::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            eprintln!("\ninterrupted, aborting run...");
            handle.abort("interrupted by user");
        }
    });

    let snapshot_path = args.snapshot_out.clone().unwrap_or_else(|| default_snapshot_path(&args.workflow));
    let mut printer = Printer::new(args.output);
    #[cfg(feature = "provenance")]
    let mut provenance = args.provenance_out.as_ref().map(|_| graphrt_core::provenance::Recorder::new());
    let mut code = EXIT_FAILED;
    let mut chunks = Vec::new();
    while let Some(event) = stream.next().await {
        #[cfg(feature = "heal")]
        if let Some(observation) = observation.as_deref_mut() {
            observe_event(observation, &event);
        }
        tracer.on_event(&event);
        #[cfg(feature = "provenance")]
        if let Some(recorder) = provenance.as_mut() {
            recorder.observe(&event);
        }
        if args.output == OutputMode::Text {
            assembler.push_into(&event, &mut chunks);
            for chunk in chunks.drain(..) {
                printer.text(&chunk.text)?;
            }
        }
        if let Some(c) = printer.event(&event, &snapshot_path)? {
            code = c;
        }
    }
    interrupt.abort();
    tracer.finish();
    #[cfg(feature = "provenance")]
    if let (Some(recorder), Some(path)) = (&provenance, &args.provenance_out) {
        let text = pretty(&recorder.finish())?;
        std::fs::write(path, format!("{text}\n"))
            .map_err(|e| CliError::failed(format!("cannot write {}: {e}", path.display())))?;
    }
    if let Some(telemetry) = &telemetry {
        telemetry.shutdown().await;
    }
    #[cfg(feature = "record")]
    if let Some(session) = &recording {
        #[cfg(feature = "heal")]
        {
            code = match observation {
                Some(observation) => {
                    let (code, misses) = crate::recording::finish_quietly(session, code);
                    observation.misses = misses;
                    code
                }
                None => crate::recording::finish(session, code),
            };
        }
        #[cfg(not(feature = "heal"))]
        {
            code = crate::recording::finish(session, code);
        }
    }
    Ok(code)
}

#[cfg(feature = "heal")]
/// Keep what a caller of [`observe`] needs of one event.
fn observe_event(observation: &mut Observation, event: &Event) {
    match event {
        Event::NodeFailed { node_id, error, error_type, handled, .. } => observation.failures.push(NodeFailure {
            node_id: node_id.to_string(),
            kind: error_type.clone(),
            message: error.clone(),
            handled: *handled,
        }),
        Event::RunFailed { error, .. } => observation.error = Some(error.clone()),
        Event::RunAborted { reason, .. } => observation.error = Some(reason.clone()),
        _ => {}
    }
}

/// `sys.workflow_dir` (the absolute folder of the workflow file) and
/// `sys.run_dir` (the current directory), those that can be found.
pub fn run_dirs(workflow: &Path) -> Vec<(&'static str, PathBuf)> {
    let cwd = std::env::current_dir().ok();
    let parent = workflow.parent().unwrap_or(Path::new(""));
    let folder = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
    let workflow_dir = std::fs::canonicalize(folder)
        .ok()
        .or_else(|| cwd.as_ref().map(|cwd| cwd.join(folder)))
        .map(|dir| strip_verbatim(&dir));
    let mut dirs = Vec::new();
    if let Some(dir) = workflow_dir {
        dirs.push((WORKFLOW_DIR, dir));
    }
    if let Some(dir) = cwd {
        dirs.push((RUN_DIR, dir));
    }
    dirs
}

/// `sys` name of the workflow file's folder.
pub const WORKFLOW_DIR: &str = "workflow_dir";
/// `sys` name of the folder `graphrt run` was started in.
pub const RUN_DIR: &str = "run_dir";

/// Windows `canonicalize` gives `\\?\C:\...`, which templates and plugins should not see.
fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

/// `--session-id`, `--user-id`, `--tag` and `--metadata`.
fn run_context(args: &RunArgs) -> Result<crate::otel::RunContext, CliError> {
    let mut metadata = IndexMap::new();
    for raw in &args.metadata {
        let (key, value) = raw
            .split_once('=')
            .ok_or_else(|| CliError::usage(format!("expected `--metadata key=value`, got `{raw}`")))?;
        if key.is_empty() {
            return Err(CliError::usage(format!("missing key in `--metadata {raw}`")));
        }
        metadata.insert(key.to_owned(), value.to_owned());
    }
    Ok(crate::otel::RunContext {
        session_id: args.session_id.clone(),
        user_id: args.user_id.clone(),
        tags: args.tags.clone(),
        metadata,
    })
}

fn collect_inputs(args: &RunArgs) -> Result<IndexMap<String, Value>, CliError> {
    let mut inputs = IndexMap::new();
    if let Some(source) = &args.inputs_json {
        inputs.extend(setup::read_inputs_json(source)?);
    }
    for raw in &args.inputs {
        let (k, v) = setup::parse_assignment(raw)?;
        inputs.insert(k, v);
    }
    Ok(inputs)
}

/// `--file`: the local files become `sys.files`, served to the run's nodes
/// (vision, document extraction) by the references given here.
#[cfg(feature = "files")]
fn attach_files(args: &RunArgs, input: &mut RunInput, options: &mut ServiceOptions) -> Result<(), CliError> {
    if args.files.is_empty() {
        return Ok(());
    }
    if args.resume.is_some() {
        return Err(CliError::usage("`--file` starts a run; a resumed run keeps the files it started with"));
    }
    if input.sys.contains_key("files") {
        return Err(CliError::usage("give the run's files with `--file` or `--sys files=...`, not both"));
    }
    let (files, attached) = crate::files::attach(&args.files)?;
    input.sys.insert("files".to_owned(), Value::array(files.into_iter().map(Value::from)));
    options.attached_files = attached;
    Ok(())
}

fn load_resume(path: &Path, raw_inputs: &[String]) -> Result<ResumeFrom, CliError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| CliError::usage(format!("cannot read snapshot `{}`: {e}", path.display())))?;
    let snapshot = Snapshot::from_json(&text)
        .map_err(|e| CliError::usage(format!("invalid snapshot `{}`: {e}", path.display())))?;
    let mut inputs = IndexMap::new();
    for raw in raw_inputs {
        let (node, json) =
            raw.split_once('=').ok_or_else(|| CliError::usage(format!("expected `node_id=json`, got `{raw}`")))?;
        let value = match serde_json::from_slice::<serde_json::Value>(json.as_bytes()) {
            Ok(v) => Value::from_json(v),
            Err(_) => Value::from(json),
        };
        inputs.insert(node.to_owned(), value);
    }
    Ok(ResumeFrom::new(snapshot, inputs))
}

/// `<dir>/<stem>.snapshot.json` next to the workflow.
pub fn default_snapshot_path(workflow: &Path) -> PathBuf {
    let stem = workflow.file_stem().and_then(|s| s.to_str()).unwrap_or("workflow");
    workflow.with_file_name(format!("{stem}.snapshot.json"))
}

/// Writes run output to stdout / stderr according to the output mode.
struct Printer {
    mode: OutputMode,
    printed_text: bool,
    run_id: String,
    /// Node failures the run outlived: handled by an error strategy, or inside
    /// a container body that went on (an iteration item in continue-on-error
    /// mode). Reported with the result so a succeeded run does not hide them.
    node_errors: Vec<ReportedNodeError>,
    /// The finished items each `iteration` reported when the run's budget
    /// stopped it, by node id: printed with the failure.
    #[cfg(feature = "parallel-budget")]
    partial: serde_json::Map<String, serde_json::Value>,
}

/// One entry of the `errors` list of `-o json`.
#[derive(serde::Serialize)]
struct ReportedNodeError {
    node_id: String,
    /// Frame the node ran in: empty for the top level, `<container>[<index>]` in a body.
    frame: String,
    error_type: String,
    error: String,
    handled: bool,
}

impl Printer {
    fn new(mode: OutputMode) -> Self {
        Self {
            mode,
            printed_text: false,
            run_id: String::new(),
            node_errors: Vec::new(),
            #[cfg(feature = "parallel-budget")]
            partial: serde_json::Map::new(),
        }
    }

    /// Nothing is printed (`graphrt heal` runs workflows this way).
    #[cfg(feature = "heal")]
    fn quiet(&self) -> bool {
        self.mode == OutputMode::Quiet
    }

    #[cfg(not(feature = "heal"))]
    fn quiet(&self) -> bool {
        false
    }

    fn text(&mut self, text: &str) -> Result<(), CliError> {
        if text.is_empty() || self.quiet() {
            return Ok(());
        }
        self.printed_text = true;
        let mut out = std::io::stdout().lock();
        out.write_all(text.as_bytes()).and_then(|()| out.flush()).map_err(io_error)
    }

    /// The items each `iteration` finished before the budget stopped the run,
    /// by node id, when there are any.
    #[cfg(feature = "parallel-budget")]
    fn partial(&self) -> Option<serde_json::Value> {
        (!self.partial.is_empty()).then(|| serde_json::Value::Object(self.partial.clone()))
    }

    #[cfg(not(feature = "parallel-budget"))]
    fn partial(&self) -> Option<serde_json::Value> {
        None
    }

    fn line(&self, line: &str) -> Result<(), CliError> {
        if self.quiet() {
            return Ok(());
        }
        let mut out = std::io::stdout().lock();
        writeln!(out, "{line}").map_err(io_error)
    }

    /// Handle one event; terminal events return the process exit code.
    fn event(&mut self, event: &Event, snapshot_path: &Path) -> Result<Option<u8>, CliError> {
        if let Event::RunStarted { run_id, .. } = event {
            self.run_id.clone_from(run_id);
        }
        if self.mode == OutputMode::Events {
            self.line(&serde_json::to_string(event).map_err(json_error)?)?;
        }
        match event {
            Event::NodeProgress { node_id, name, data, .. } if name == "warning" && self.mode == OutputMode::Text => {
                let json = data.to_json();
                let message = json.get("message").and_then(serde_json::Value::as_str).unwrap_or_default();
                eprintln!("warning: node `{node_id}`: {message}");
                Ok(None)
            }
            #[cfg(feature = "parallel-budget")]
            Event::NodeProgress { node_id, name, data, .. } if name == ITERATION_PARTIAL_PROGRESS => {
                self.partial.insert(node_id.to_string(), data.to_json());
                Ok(None)
            }
            Event::NodeFailed { frame, node_id, error, error_type, handled, .. } => {
                if self.mode == OutputMode::Text && *handled {
                    eprintln!("warning: node `{node_id}` failed and was handled: {error}");
                } else if matches!(self.mode, OutputMode::Text | OutputMode::Json) {
                    self.node_errors.push(ReportedNodeError {
                        node_id: node_id.to_string(),
                        frame: frame.to_string(),
                        error_type: error_type.clone(),
                        error: error.clone(),
                        handled: *handled,
                    });
                }
                Ok(None)
            }
            Event::RunSucceeded { outputs, usage, handled_errors, elapsed_ms } => {
                match self.mode {
                    OutputMode::Text => {
                        if self.printed_text {
                            self.line("")?;
                        } else if !outputs.is_empty() {
                            self.line(&pretty(&outputs_json(outputs))?)?;
                        }
                        let partial = if *handled_errors > 0 {
                            format!(", {handled_errors} handled error(s)")
                        } else {
                            String::new()
                        };
                        for failure in &self.node_errors {
                            eprintln!(
                                "warning: node `{}` failed in `{}`: {}",
                                failure.node_id, failure.frame, failure.error
                            );
                        }
                        eprintln!("done in {elapsed_ms} ms, {} tokens{partial}", usage.total_tokens);
                    }
                    OutputMode::Json => {
                        let mut result = serde_json::json!({
                            "run_id": self.run_id,
                            "status": "succeeded",
                            "outputs": outputs_json(outputs),
                            "usage": usage,
                            "handled_errors": handled_errors,
                            "elapsed_ms": elapsed_ms,
                        });
                        if let Some(fields) = result.as_object_mut()
                            && !self.node_errors.is_empty()
                        {
                            fields
                                .insert("errors".into(), serde_json::to_value(&self.node_errors).map_err(json_error)?);
                        }
                        self.line(&pretty(&result)?)?;
                    }
                    OutputMode::Events => {}
                    #[cfg(feature = "heal")]
                    OutputMode::Quiet => {}
                }
                Ok(Some(EXIT_OK))
            }
            Event::RunFailed { error, error_type, usage, elapsed_ms } => {
                match self.mode {
                    OutputMode::Json => {
                        let mut result = serde_json::json!({
                            "run_id": self.run_id, "status": "failed", "error": error, "error_type": error_type,
                            "usage": usage, "elapsed_ms": elapsed_ms,
                        });
                        if let Some(partial) = self.partial()
                            && let Some(fields) = result.as_object_mut()
                        {
                            fields.insert("partial".into(), partial);
                        }
                        self.line(&pretty(&result)?)?;
                    }
                    #[cfg(feature = "heal")]
                    OutputMode::Quiet => {}
                    _ => {
                        if self.printed_text {
                            self.line("")?;
                        }
                        if let Some(partial) = self.partial() {
                            eprintln!("partial output, the items finished before the budget ran out:");
                            self.line(&pretty(&partial)?)?;
                        }
                        eprintln!("error: run failed: {error}");
                    }
                }
                Ok(Some(EXIT_FAILED))
            }
            Event::RunAborted { reason, .. } => {
                if self.mode == OutputMode::Json {
                    let result = serde_json::json!({"run_id": self.run_id, "status": "aborted", "reason": reason});
                    self.line(&pretty(&result)?)?;
                } else if !self.quiet() {
                    eprintln!("run aborted: {reason}");
                }
                Ok(Some(EXIT_ABORTED))
            }
            Event::RunPaused { reasons, snapshot } => {
                let json = snapshot.to_json().map_err(json_error)?;
                std::fs::write(snapshot_path, json).map_err(|e| {
                    CliError::failed(format!("cannot write snapshot `{}`: {e}", snapshot_path.display()))
                })?;
                match self.mode {
                    OutputMode::Json => {
                        let result = serde_json::json!({
                            "run_id": self.run_id, "status": "paused",
                            "reasons": reasons, "snapshot": snapshot_path.display().to_string(),
                        });
                        self.line(&pretty(&result)?)?;
                    }
                    #[cfg(feature = "heal")]
                    OutputMode::Quiet => {}
                    _ => {
                        if self.printed_text {
                            self.line("")?;
                        }
                        print_pause_help(reasons, snapshot_path);
                    }
                }
                Ok(Some(EXIT_PAUSED))
            }
            _ => Ok(None),
        }
    }
}

fn print_pause_help(reasons: &[PauseReason], snapshot_path: &Path) {
    eprintln!("run paused; snapshot written to {}", snapshot_path.display());
    // A node inside a child run is keyed by its frame too (builds with child
    // runs). Elsewhere the node id alone answers it.
    let key = |reason: &PauseReason| {
        let node = reason.node_id.clone()?;
        #[cfg(feature = "subagents")]
        if !reason.frame.is_empty() {
            return Some(format!("{}/{node}", reason.frame));
        }
        Some(node)
    };
    for reason in reasons {
        let node = key(reason).unwrap_or_else(|| "-".to_owned());
        eprintln!("  waiting: {} (node `{node}`)", reason.kind);
        if !reason.data.is_null() {
            eprintln!("  details: {}", serde_json::to_string(&reason.data).unwrap_or_default());
        }
    }
    let node = reasons.iter().find_map(key).unwrap_or_else(|| "<node>".to_owned());
    eprintln!(
        "resume with: graphrt run <workflow> --resume {} --resume-input '{node}={{\"action\":\"<id>\",\"values\":{{}}}}'",
        snapshot_path.display()
    );
}

fn outputs_json(outputs: &IndexMap<String, Value>) -> serde_json::Value {
    serde_json::Value::Object(outputs.iter().map(|(k, v)| (k.clone(), v.to_json())).collect())
}

fn pretty(value: &serde_json::Value) -> Result<String, CliError> {
    serde_json::to_string_pretty(value).map_err(json_error)
}

fn io_error(e: std::io::Error) -> CliError {
    CliError::failed(format!("writing output: {e}"))
}

fn json_error(e: serde_json::Error) -> CliError {
    CliError::failed(format!("encoding JSON: {e}"))
}

/// The subagents the workflow can reach (what it lists, what those list in
/// turn). Each must be a workflow file of the folder that can run as one, so a
/// misnamed one stops the run before it starts. Every file of the folder is
/// loaded, only the reachable ones are checked.
#[cfg(feature = "subagents")]
fn check_listed(
    graph: &graphrt_core::graph::Graph,
    linked: &IndexMap<String, graphrt_core::engine::LinkedWorkflow>,
    from_bundle: bool,
) -> Result<Vec<String>, CliError> {
    let mut seen: Vec<String> = Vec::new();
    setup::check_calls(graph, |called| linked.get(called).map(|l| l.graph().as_ref()), "the workflow")?;
    let mut queue: Vec<(String, String)> =
        setup::listed(graph).into_iter().map(|name| ("the workflow".to_owned(), name)).collect();
    while let Some((by, name)) = queue.pop() {
        if seen.contains(&name) {
            continue;
        }
        let Some(link) = linked.get(&name) else {
            if from_bundle {
                return Err(CliError::invalid(format!(
                    "{by} lists subagent `{name}`, which the bundle does not carry: build it again with \
                     `graphrt bundle build --workflows DIR`"
                )));
            }
            return Err(CliError::usage(format!(
                "--workflows: {by} lists subagent `{name}`, but no workflow file there is named `{name}`"
            )));
        };
        link.check()
            .map_err(|why| CliError::usage(format!("--workflows: subagent `{name}` cannot run as one: {why}")))?;
        setup::check_calls(
            link.graph(),
            |called| linked.get(called).map(|l| l.graph().as_ref()),
            &format!("`{name}`"),
        )?;
        let lister = format!("`{name}`");
        queue.extend(setup::listed(link.graph()).into_iter().map(|next| (lister.clone(), next)));
        seen.push(name);
    }
    Ok(seen)
}

/// The workflow files of `path` (one file, or each `.yaml`, `.yml` and `.json`
/// of a directory), each with its file name as the workflow's name.
#[cfg(feature = "subagents")]
fn workflow_files(path: &std::path::Path) -> Result<Vec<(String, std::path::PathBuf)>, CliError> {
    let name_of = |p: &std::path::Path| p.file_stem().and_then(|s| s.to_str()).unwrap_or("workflow").to_owned();
    if path.is_file() {
        return Ok(vec![(name_of(path), path.to_path_buf())]);
    }
    let entries = std::fs::read_dir(path)
        .map_err(|e| CliError::usage(format!("--workflows: cannot read `{}`: {e}", path.display())))?;
    let mut paths = Vec::new();
    for entry in entries {
        let entry =
            entry.map_err(|e| CliError::usage(format!("--workflows: cannot read `{}`: {e}", path.display())))?;
        paths.push(entry.path());
    }
    // Workflow files only: not the snapshots a paused run writes next to them,
    // nor an MCP configuration.
    let workflow = |p: &std::path::Path| {
        p.is_file()
            && matches!(p.extension().and_then(|e| e.to_str()), Some("yaml" | "yml" | "json"))
            && !p.to_string_lossy().ends_with(".snapshot.json")
            && !setup::is_mcp_config(p)
    };
    let mut found: Vec<(String, std::path::PathBuf)> =
        paths.into_iter().filter(|p| workflow(p)).map(|p| (name_of(&p), p)).collect();
    found.sort();
    Ok(found)
}
