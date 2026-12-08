//! `graphrt run --record FILE` and `--replay FILE`: every call that leaves the
//! run is kept in one file and served from it later (see `docs/recording.md`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use graphrt_core::Services;
use graphrt_core::node::Registry;
use graphrt_record::{Mode, RecordError, RecordingConfig, Rules, Session};

use crate::args::RecordingArgs;
use crate::error::{CliError, EXIT_FAILED, EXIT_OK};
use crate::setup::ServiceOptions;

/// The built-in node kinds recorded whole, besides the nodes plugins add (child process, HTTP,
/// WebAssembly and the plugins of a `.grt` bundle): they reach the network, a vector store,
/// a sandbox or the files of the host. Every other node only tells its calls which node it is.
const WHOLE_KINDS: [&str; 4] = ["http-request", "knowledge-retrieval", "code", "document-extractor"];

/// What the flags and the project config ask for, `None` when the run is not recorded.
///
/// The flags win over the project config.
///
/// @throws CliError - a usage error when the settings cannot be used.
pub fn plan(
    args: &RecordingArgs,
    project: Option<&RecordingConfig>,
    name: &str,
) -> Result<Option<RecordingConfig>, CliError> {
    let from_flags = match (&args.record, &args.replay) {
        (Some(file), _) => Some((file.clone(), Mode::Record)),
        (None, Some(file)) => Some((file.clone(), if args.record_missing { Mode::Auto } else { Mode::Replay })),
        (None, None) => None,
    };
    let mut config = match (from_flags, project) {
        (Some((file, mode)), project) => RecordingConfig {
            file,
            mode,
            redact: project.map(|p| p.redact.clone()).unwrap_or_default(),
            ignore: project.map(|p| p.ignore.clone()).unwrap_or_default(),
        },
        (None, Some(project)) => project.clone(),
        (None, None) => return Ok(None),
    };
    config.redact.extend(args.redact.iter().cloned());
    config.ignore.extend(args.ignore.iter().cloned());
    config.file = PathBuf::from(config.file.to_string_lossy().replace("{workflow}", name));
    Ok(Some(config))
}

/// The name `{workflow}` stands for: the file's name without its extension.
pub fn name_of(path: &Path) -> &str {
    path.file_stem().and_then(|s| s.to_str()).unwrap_or("workflow")
}

/// Open what the flags and the project config ask for, if anything, and hand the session to
/// the services of `options`. The caller wraps the node registry of its run with
/// [`instrument_registry`].
///
/// @throws CliError - a usage error when the settings or the file cannot be used.
pub fn begin(
    args: &RecordingArgs,
    project: Option<&RecordingConfig>,
    name: &str,
    options: &mut ServiceOptions,
) -> Result<Option<Arc<Session>>, CliError> {
    let Some(config) = plan(args, project, name)? else { return Ok(None) };
    let session = open(&config, options)?;
    options.recording = Some(Arc::clone(&session));
    Ok(Some(session))
}

/// Open the session: the recording file and the rules, with every secret the
/// host knows (the env file and the secrets of the process environment).
///
/// @throws CliError - the recording cannot be opened.
pub fn open(config: &RecordingConfig, options: &ServiceOptions) -> Result<Arc<Session>, CliError> {
    let mut secrets: Vec<String> =
        options.env_file.iter().filter(|(name, _)| looks_secret(name)).map(|(_, v)| v.clone()).collect();
    secrets.extend(std::env::vars().filter(|(name, _)| looks_secret(name)).map(|(_, v)| v));
    secrets.retain(|value| value.len() >= 8);
    let rules = Rules::new(&config.redact, &config.ignore).with_secrets(secrets);
    let created_by = format!("graphrt {}", env!("CARGO_PKG_VERSION"));
    let session = Session::open(&config.file, config.mode, rules, Some(&created_by)).map_err(|e| match e {
        RecordError::Config(message) => CliError::usage(message),
        other => CliError::usage(other.to_string()),
    })?;
    Ok(session)
}

fn looks_secret(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    ["KEY", "TOKEN", "SECRET", "PASSWORD", "PASSWD", "CREDENTIAL"].iter().any(|word| name.contains(word))
}

/// Node kinds that run for real in every replay of this process instead of being served from the
/// recording (set once by `graphrt heal`, whose edits to such a node are what it proves).
#[cfg(feature = "heal")]
static RUN_FOR_REAL: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// Let nodes of `kinds` run for real in the replays of this process. The first call wins.
#[cfg(feature = "heal")]
pub fn run_for_real(kinds: &[&str]) {
    let _already_set = RUN_FOR_REAL.set(kinds.iter().map(|kind| (*kind).to_owned()).collect());
}

/// Wrap the nodes: plugin nodes and the kinds of [`WHOLE_KINDS`] are recorded, all are scoped.
/// Safe to call again after more plugins were registered (a bundle's): a node that
/// is wrapped twice records once.
pub fn instrument_registry(registry: &mut Registry, session: &Arc<Session>) {
    let builtin: BTreeSet<String> = crate::setup::builtin_registry().kinds().map(str::to_owned).collect();
    let mut recorded: BTreeSet<String> =
        registry.kinds().filter(|kind| !builtin.contains(*kind)).map(str::to_owned).collect();
    recorded.extend(WHOLE_KINDS.iter().map(|kind| (*kind).to_owned()));
    #[cfg(feature = "heal")]
    if let Some(kinds) = RUN_FOR_REAL.get() {
        recorded.retain(|kind| !kinds.iter().any(|real| real == kind));
    }
    graphrt_record::instrument_registry(registry, session, &recorded);
}

/// Wrap the model providers and the tool providers of the run.
pub fn instrument_services(services: &mut Services, session: &Arc<Session>) {
    if let Some(models) = services.get::<graphrt_llm::ModelRegistry>() {
        let mut models = models.clone();
        graphrt_record::instrument_models(&mut models, session);
        services.insert(models);
    } else {
        let mut models = graphrt_llm::ModelRegistry::new();
        graphrt_record::instrument_models(&mut models, session);
        if !models.is_empty() {
            services.insert(models);
        }
    }
    if let Some(tools) = services.get::<graphrt_core::tool::ToolRegistry>() {
        let wrapped = graphrt_record::instrument_tools(tools, session);
        services.insert(wrapped);
    } else {
        let wrapped = graphrt_record::instrument_tools(&graphrt_core::tool::ToolRegistry::new(), session);
        if wrapped.providers().next().is_some() {
            services.insert(wrapped);
        }
    }
}

/// Print what the session did on stderr, and return it.
pub fn report(session: &Session) -> graphrt_record::Summary {
    let summary = session.finish();
    let file = session.path().display();
    match session.mode() {
        Mode::Record => eprintln!("recording: wrote {} call(s) to {file}", summary.recorded),
        Mode::Replay => eprintln!("recording: replayed {} call(s) from {file}", summary.served),
        Mode::Auto => eprintln!(
            "recording: replayed {} call(s), recorded {} new one(s) in {file}",
            summary.served, summary.recorded
        ),
    }
    if session.mode() != Mode::Record && !summary.unused.is_empty() {
        eprintln!(
            "warning: recording: {} recorded call(s) were not used: {}",
            summary.unused.len(),
            summary.unused.join("; ")
        );
    }
    summary
}

/// Report what the session did, and turn a replay that missed calls into a failed run.
pub fn finish(session: &Session, code: u8) -> u8 {
    let summary = report(session);
    if summary.misses.is_empty() {
        return code;
    }
    if code == EXIT_OK {
        // A node swallowed the error (an agent hands a failed tool call to its model): the run
        // fails anyway, with the first calls that were missing.
        for message in summary.misses.iter().take(3) {
            eprintln!("error: {message}");
        }
        if summary.misses.len() > 3 {
            eprintln!("error: {} more call(s) were not in the recording", summary.misses.len() - 3);
        }
        eprintln!("error: the run finished, but {} call(s) were not in the recording", summary.misses.len());
        return EXIT_FAILED;
    }
    eprintln!("recording: {} call(s) were not in the recording", summary.misses.len());
    code
}

#[cfg(feature = "heal")]
/// Like [`finish`], and prints nothing: the calls the recording did not have are returned.
///
/// A replay that finished but missed calls ends as a failed run.
pub fn finish_quietly(session: &Session, code: u8) -> (u8, Vec<String>) {
    let summary = session.finish();
    let code = if code == EXIT_OK && !summary.misses.is_empty() { EXIT_FAILED } else { code };
    (code, summary.misses)
}
