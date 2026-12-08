//! The project config, `graphrt.yaml`: the flags a project passes to every
//! run (plugin folders, the env file, the providers file, budgets), read
//! automatically so `graphrt run workflow.yaml` needs nothing else.
//!
//! It is looked for in the folder of the workflow and the folders above it,
//! then in the current directory and the folders above it, like
//! `pyproject.toml`. `--config FILE` names one, `--no-config` reads none.
//! Relative paths in it are read against its own folder, and `~/` against the
//! home folder. A flag wins over the file, and the file over the environment.
//!
//! ```yaml
//! plugins: [plugins]              # like --plugins, searched first
//! default_plugins: false          # like --no-default-plugins
//! trust_plugins: [sales]          # like --trust-plugin
//! env_file: ~/.config/shop/.env   # like --env-file (refused when other users can read it)
//! # or, for a project that also runs in a container whose secrets come as variables:
//! # env_file: { path: ~/.config/shop/.env, optional: true }
//! providers: providers.yaml       # like --providers
//! mcp: mcp.json                   # like --mcp
//! knowledge: kb.yaml              # like --knowledge
//! workflows: workflows            # like run --workflows
//! model: openai/gpt-5.4-mini      # like --model
//! plugin_env:                     # settings of process plugins, by plugin name
//!   pptx-template:
//!     PPTX_TEMPLATE_INPUT_DIRS: ./data,./templates   # ./ and ../ items: against this folder
//!     PPTX_TEMPLATE_OUTPUT_DIR: ./out
//! recording:                      # like --record / --replay, for every run
//!   file: recordings/{workflow}.jsonl
//!   mode: replay                  # record | replay | auto
//!   redact: [customer.email]      # like --redact
//!   ignore: [request_id]          # like --ignore
//! run:
//!   timeout_ms: 900000            # like --timeout-ms
//!   max_steps: 5000               # like --max-steps
//!   max_tokens_per_run: 200000    # like --max-tokens-per-run
//!   max_cost_per_run: 0.50        # like --max-cost-per-run
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::args::{PluginArgs, ServiceArgs};
use crate::error::CliError;

/// File names of a project config, in the order they are looked for.
pub const FILE_NAMES: [&str; 2] = ["graphrt.yaml", "graphrt.yml"];

/// How a command finds its project config.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Lookup {
    /// Look next to the workflow, then in the current directory.
    #[default]
    Auto,
    /// This file (`--config`).
    File(PathBuf),
    /// None (`--no-config`).
    Off,
}

impl Lookup {
    /// From `--config` and `--no-config`.
    pub fn from_flags(config: Option<&Path>, no_config: bool) -> Self {
        match (config, no_config) {
            (_, true) => Self::Off,
            (Some(file), false) => Self::File(file.to_path_buf()),
            (None, false) => Self::Auto,
        }
    }
}

/// A project config as written.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectFile {
    #[serde(default)]
    plugins: Vec<String>,
    default_plugins: Option<bool>,
    /// Read only to say it is ignored: a project that someone else wrote must not switch off a protection of the user.
    plugin_yank_check: Option<serde_json::Value>,
    #[serde(default)]
    trust_plugins: Vec<String>,
    env_file: Option<EnvFileSetting>,
    providers: Option<String>,
    mcp: Option<String>,
    knowledge: Option<String>,
    workflows: Option<String>,
    model: Option<String>,
    #[serde(default)]
    plugin_env: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    #[serde(default)]
    run: RunDefaults,
    #[cfg(feature = "record")]
    recording: Option<graphrt_record::RecordingConfig>,
}

/// `env_file`: a path, or `{path, optional}`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum EnvFileSetting {
    Path(String),
    Spec(EnvFileSpec),
}

/// `env_file: {path: ..., optional: true}`: a missing file is skipped, so the
/// same project runs where the variables come from the process environment
/// (a container with its secrets as environment variables).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvFileSpec {
    path: String,
    #[serde(default)]
    optional: bool,
}

/// The `run` block: budgets of every run.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunDefaults {
    timeout_ms: Option<u64>,
    max_steps: Option<u64>,
    max_tokens_per_run: Option<u64>,
    max_cost_per_run: Option<f64>,
}

/// A project config read from disk, its paths made absolute.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Project {
    /// The file it was read from.
    pub path: PathBuf,
    pub plugins: Vec<PathBuf>,
    pub default_plugins: Option<bool>,
    pub trust_plugins: Vec<String>,
    pub env_file: Option<PathBuf>,
    /// `env_file.optional`: a missing env file is skipped instead of refused.
    pub env_file_optional: bool,
    pub providers: Option<PathBuf>,
    pub mcp: Option<PathBuf>,
    pub knowledge: Option<PathBuf>,
    pub workflows: Option<PathBuf>,
    pub model: Option<String>,
    /// `plugin_env`: variables per plugin name, path items made absolute.
    pub plugin_env: crate::extensions::PluginEnv,
    pub timeout_ms: Option<u64>,
    pub max_steps: Option<u64>,
    pub max_tokens_per_run: Option<u64>,
    /// In millionths of the price unit, as `--max-cost-per-run` keeps it.
    pub max_cost_per_run: Option<u64>,
    /// `recording`: record or replay every run, its file made absolute.
    #[cfg(feature = "record")]
    pub recording: Option<graphrt_record::RecordingConfig>,
}

/// The project config of `workflow` as `lookup` says, `None` when there is none.
///
/// @throws CliError - a usage error when the file cannot be read or holds an
///   unknown key or a value of the wrong type.
pub fn find(workflow: &Path, lookup: &Lookup) -> Result<Option<Project>, CliError> {
    let path = match lookup {
        Lookup::Off => return Ok(None),
        Lookup::File(file) => file.clone(),
        Lookup::Auto => {
            let cwd = std::env::current_dir().ok();
            match discover(workflow, cwd.as_deref()) {
                Some(path) => path,
                None => return Ok(None),
            }
        }
    };
    load(&path).map(Some)
}

/// What a project config may not do: switch off the check of the installed plugins against the marketplace's yanks.
/// Only the user does that (`GRAPHRT_PLUGIN_YANK_CHECK`, `GRAPHRT_MARKETPLACE`, `--no-default-plugins`).
const IGNORED_PLUGIN_YANK_CHECK: &str = "`plugin_yank_check` is ignored: a project config cannot turn off the check of \
installed plugins against the marketplace's yanks (set GRAPHRT_PLUGIN_YANK_CHECK=off in your environment to do that)";

/// The first project config in the folder of `workflow` or above it, else in
/// `cwd` or above it.
pub fn discover(workflow: &Path, cwd: Option<&Path>) -> Option<PathBuf> {
    let workflow_dir = absolute(workflow.parent().unwrap_or(Path::new("")), cwd);
    let from_workflow = workflow_dir.as_deref().and_then(first_above);
    from_workflow.or_else(|| cwd.and_then(first_above))
}

/// `path` made absolute against `cwd` (an empty path is `cwd` itself).
fn absolute(path: &Path, cwd: Option<&Path>) -> Option<PathBuf> {
    if path.is_absolute() {
        return Some(path.to_path_buf());
    }
    cwd.map(|cwd| if path.as_os_str().is_empty() { cwd.to_path_buf() } else { cwd.join(path) })
}

fn first_above(dir: &Path) -> Option<PathBuf> {
    dir.ancestors().find_map(|folder| FILE_NAMES.iter().map(|name| folder.join(name)).find(|file| file.is_file()))
}

/// Read the project config at `path`.
///
/// @throws CliError - a usage error naming the file.
pub fn load(path: &Path) -> Result<Project, CliError> {
    let what = format!("project config `{}`", path.display());
    let text = std::fs::read_to_string(path).map_err(|e| CliError::usage(format!("cannot read {what}: {e}")))?;
    let base = path.parent().unwrap_or(Path::new("."));
    parse(&text, path, base)
}

/// Parse a project config whose relative paths are read against `base`.
fn parse(text: &str, path: &Path, base: &Path) -> Result<Project, CliError> {
    let what = format!("project config `{}`", path.display());
    let value = if text.trim().is_empty() {
        serde_json::Value::Object(serde_json::Map::new())
    } else {
        crate::setup::parse_structured(text, &what)?
    };
    let file: ProjectFile =
        serde_json::from_value(value).map_err(|e| CliError::usage(format!("invalid {what}: {e}")))?;
    if file.plugin_yank_check.is_some() {
        eprintln!("warning: {what}: {IGNORED_PLUGIN_YANK_CHECK}");
    }
    let resolve = |raw: &str| resolve_path(raw, base);
    let max_cost_per_run = match file.run.max_cost_per_run {
        Some(amount) => {
            Some(cost_micros(amount).map_err(|why| CliError::usage(format!("{what}: run.max_cost_per_run {why}")))?)
        }
        None => None,
    };
    if let Some(model) = &file.model
        && !model.contains('/')
    {
        return Err(CliError::usage(format!("{what}: `model` is `PROVIDER/NAME`, got `{model}`")));
    }
    let plugin_env = plugin_env(&file.plugin_env, base).map_err(|why| CliError::usage(format!("{what}: {why}")))?;
    Ok(Project {
        path: path.to_path_buf(),
        plugins: file.plugins.iter().map(|dir| resolve(dir)).collect(),
        default_plugins: file.default_plugins,
        trust_plugins: file.trust_plugins,
        env_file: file.env_file.as_ref().map(|setting| match setting {
            EnvFileSetting::Path(raw) | EnvFileSetting::Spec(EnvFileSpec { path: raw, .. }) => resolve(raw),
        }),
        env_file_optional: matches!(file.env_file, Some(EnvFileSetting::Spec(EnvFileSpec { optional: true, .. }))),
        providers: file.providers.as_deref().map(resolve),
        mcp: file.mcp.as_deref().map(resolve),
        knowledge: file.knowledge.as_deref().map(resolve),
        workflows: file.workflows.as_deref().map(resolve),
        model: file.model,
        plugin_env,
        timeout_ms: file.run.timeout_ms,
        max_steps: file.run.max_steps,
        max_tokens_per_run: file.run.max_tokens_per_run,
        max_cost_per_run,
        #[cfg(feature = "record")]
        recording: file.recording.map(|mut recording| {
            recording.file = resolve(&recording.file.to_string_lossy());
            recording
        }),
    })
}

/// The `plugin_env` block: every value a text (numbers and booleans as written), and every
/// comma-separated item that starts with `./`, `../` or `~/` (or is `.` or `~`) made absolute
/// against `base`, so a project's folders work from any current directory.
fn plugin_env(
    raw: &BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    base: &Path,
) -> Result<crate::extensions::PluginEnv, String> {
    let mut env = crate::extensions::PluginEnv::new();
    for (plugin, variables) in raw {
        let mut resolved = BTreeMap::new();
        for (name, value) in variables {
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err(format!("plugin_env.{plugin}: `{name}` is not an environment variable name"));
            }
            let text = match value {
                serde_json::Value::String(text) => text.clone(),
                serde_json::Value::Number(number) => number.to_string(),
                serde_json::Value::Bool(flag) => flag.to_string(),
                _ => return Err(format!("plugin_env.{plugin}.{name} must be a text, number or boolean")),
            };
            resolved.insert(name.clone(), resolve_path_items(&text, base));
        }
        env.insert(plugin.clone(), resolved);
    }
    Ok(env)
}

/// `./data,./templates` -> `/repo/data,/repo/templates`; other items as written.
fn resolve_path_items(value: &str, base: &Path) -> String {
    value
        .split(',')
        .map(|item| {
            let trimmed = item.trim();
            let relative = [".", "..", "~"].contains(&trimmed)
                || ["./", "../", "~/", ".\\", "..\\", "~\\"].iter().any(|prefix| trimmed.starts_with(prefix));
            if !relative {
                return item.to_owned();
            }
            let inside = trimmed.strip_prefix("./").or_else(|| trimmed.strip_prefix(".\\")).unwrap_or(trimmed);
            if inside == "." { base.display().to_string() } else { resolve_path(inside, base).display().to_string() }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// `amount` in millionths, as `--max-cost-per-run` reads it.
fn cost_micros(amount: f64) -> Result<u64, String> {
    if !amount.is_finite() || !(0.0..=1.0e12).contains(&amount) {
        return Err(format!("must be between 0 and 1e12, got {amount}"));
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let micros = (amount * 1_000_000.0).round() as u64;
    Ok(micros)
}

/// `raw` against `base`, `~/...` against the home folder.
fn resolve_path(raw: &str, base: &Path) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
        && let Some(home) = home_dir()
    {
        return home.join(rest);
    }
    if raw == "~"
        && let Some(home) = home_dir()
    {
        return home;
    }
    let path = Path::new(raw);
    if path.is_absolute() { path.to_path_buf() } else { base.join(path) }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

impl Project {
    /// Fill what the flags left out. Flags win: a flag's value is kept, plugin
    /// folders of the flags are searched before the project's.
    pub fn apply(&self, services: &mut ServiceArgs) {
        self.apply_plugins(&mut services.plugins);
        if services.env_file.is_none() {
            match &self.env_file {
                Some(file) if self.env_file_optional && !file.exists() => eprintln!(
                    "project config: env file {} is missing (optional), variables come from the process environment",
                    file.display()
                ),
                other => services.env_file.clone_from(other),
            }
        }
        if services.providers.is_none() {
            services.providers.clone_from(&self.providers);
        }
        if services.mcp.is_none() {
            services.mcp.clone_from(&self.mcp);
        }
        if services.knowledge.is_none() {
            services.knowledge.clone_from(&self.knowledge);
        }
        if services.model.is_none() {
            services.model.clone_from(&self.model);
        }
        if services.timeout_ms.is_none() {
            services.timeout_ms = self.timeout_ms;
        }
        if services.max_steps.is_none() {
            services.max_steps = self.max_steps;
        }
        #[cfg(feature = "llm")]
        {
            if services.max_tokens_per_run.is_none() {
                services.max_tokens_per_run = self.max_tokens_per_run;
            }
            if services.max_cost_per_run.is_none() {
                services.max_cost_per_run = self.max_cost_per_run;
            }
        }
    }

    /// The plugin part of [`Project::apply`], for commands that only build graphs.
    pub fn apply_plugins(&self, plugins: &mut PluginArgs) {
        plugins.dirs.extend(self.plugins.iter().cloned());
        if self.default_plugins == Some(false) {
            plugins.no_default_plugins = true;
        }
        for name in &self.trust_plugins {
            if !plugins.trusted.contains(name) {
                plugins.trusted.push(name.clone());
            }
        }
        for (plugin, variables) in &self.plugin_env {
            plugins.env.entry(plugin.clone()).or_default().extend(variables.clone());
        }
    }

    /// What it sets, one line each, for `graphrt inspect`.
    pub fn describe(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let path = |p: &Path| p.display().to_string();
        if !self.plugins.is_empty() {
            lines.push(format!("plugins: {}", self.plugins.iter().map(|p| path(p)).collect::<Vec<_>>().join(", ")));
        }
        if let Some(on) = self.default_plugins {
            lines.push(format!("default_plugins: {on}"));
        }
        if !self.trust_plugins.is_empty() {
            lines.push(format!("trust_plugins: {}", self.trust_plugins.join(", ")));
        }
        // The env file's path only: its values never leave it.
        let files = [
            ("env_file", &self.env_file),
            ("providers", &self.providers),
            ("mcp", &self.mcp),
            ("knowledge", &self.knowledge),
            ("workflows", &self.workflows),
        ];
        for (key, file) in files {
            if let Some(file) = file {
                lines.push(format!("{key}: {}", path(file)));
            }
        }
        if let Some(model) = &self.model {
            lines.push(format!("model: {model}"));
        }
        // Names only: a value is the project's to show.
        for (plugin, variables) in &self.plugin_env {
            let names = variables.keys().map(String::as_str).collect::<Vec<_>>().join(", ");
            lines.push(format!("plugin_env.{plugin}: {names}"));
        }
        let budgets = [
            ("run.timeout_ms", self.timeout_ms),
            ("run.max_steps", self.max_steps),
            ("run.max_tokens_per_run", self.max_tokens_per_run),
        ];
        for (key, value) in budgets {
            if let Some(value) = value {
                lines.push(format!("{key}: {value}"));
            }
        }
        if let Some(micros) = self.max_cost_per_run {
            #[allow(clippy::cast_precision_loss)]
            let amount = micros as f64 / 1_000_000.0;
            lines.push(format!("run.max_cost_per_run: {amount}"));
        }
        #[cfg(feature = "record")]
        if let Some(recording) = &self.recording {
            lines.push(format!("recording: {} ({:?})", path(&recording.file), recording.mode));
        }
        lines
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> Result<Project, CliError> {
        parse(text, Path::new("/repo/graphrt.yaml"), Path::new("/repo"))
    }

    #[test]
    fn paths_are_read_against_the_config_folder() {
        let project = parsed(
            "plugins: [plugins, /opt/plugins]\ndefault_plugins: false\nenv_file: secrets/.env\n\
             providers: providers.yaml\nworkflows: flows\nmodel: openai/gpt-4o-mini\n\
             run: { timeout_ms: 900000, max_tokens_per_run: 200000, max_cost_per_run: 0.5 }\n",
        )
        .unwrap();
        assert_eq!(project.plugins, [PathBuf::from("/repo/plugins"), PathBuf::from("/opt/plugins")]);
        assert_eq!(project.default_plugins, Some(false));
        assert_eq!(project.env_file, Some(PathBuf::from("/repo/secrets/.env")));
        assert_eq!(project.providers, Some(PathBuf::from("/repo/providers.yaml")));
        assert_eq!(project.workflows, Some(PathBuf::from("/repo/flows")));
        assert_eq!(project.timeout_ms, Some(900_000));
        assert_eq!(project.max_tokens_per_run, Some(200_000));
        assert_eq!(project.max_cost_per_run, Some(500_000));
    }

    #[test]
    fn an_optional_env_file_is_skipped_only_when_it_is_missing() {
        let dir = std::env::temp_dir().join(format!("graphrt-project-env-{}", std::process::id()));
        let _fresh = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("graphrt.yaml");
        let optional = parse("env_file: { path: secrets.env, optional: true }\n", &config, &dir).unwrap();
        assert!(optional.env_file_optional);
        let mut services = ServiceArgs::default();
        optional.apply(&mut services);
        assert_eq!(services.env_file, None, "missing: the process environment");
        std::fs::write(dir.join("secrets.env"), "A=1\n").unwrap();
        let mut services = ServiceArgs::default();
        optional.apply(&mut services);
        assert_eq!(services.env_file, Some(dir.join("secrets.env")), "present: read as before");

        // The plain form, and `optional: false`, keep refusing a missing file later.
        for required in ["env_file: gone.env\n", "env_file: { path: gone.env }\n"] {
            let project = parse(required, &config, &dir).unwrap();
            let mut services = ServiceArgs::default();
            project.apply(&mut services);
            assert_eq!(services.env_file, Some(dir.join("gone.env")), "{required}");
        }
        assert!(parse("env_file: { path: a.env, optinal: true }\n", &config, &dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn plugin_env_paths_are_read_against_the_config_folder() {
        let project = parsed(
            "plugin_env:\n  pptx-template:\n    PPTX_TEMPLATE_INPUT_DIRS: ./data, ../shared,/abs\n    \
             PPTX_TEMPLATE_OUTPUT_DIR: .\n    PPTX_TEMPLATE_TIMEOUT_MS: 60000\n    MODE: fast\n",
        )
        .unwrap();
        let env = &project.plugin_env["pptx-template"];
        let repo = |rest: &str| Path::new("/repo").join(rest).display().to_string();
        assert_eq!(env["PPTX_TEMPLATE_INPUT_DIRS"], format!("{},{},/abs", repo("data"), repo("../shared")));
        assert_eq!(env["PPTX_TEMPLATE_OUTPUT_DIR"], "/repo");
        assert_eq!(env["PPTX_TEMPLATE_TIMEOUT_MS"], "60000");
        assert_eq!(env["MODE"], "fast");
        let mut plugins = PluginArgs::default();
        project.apply_plugins(&mut plugins);
        assert_eq!(plugins.env["pptx-template"]["MODE"], "fast");
        assert_eq!(
            project.describe().last().map(String::as_str),
            Some(
                "plugin_env.pptx-template: MODE, PPTX_TEMPLATE_INPUT_DIRS, PPTX_TEMPLATE_OUTPUT_DIR, PPTX_TEMPLATE_TIMEOUT_MS"
            )
        );
        for bad in ["plugin_env: { a: { BAD-NAME: x } }\n", "plugin_env: { a: { X: [1] } }\n", "plugin_env: [a]\n"] {
            assert!(parsed(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_home_folder_is_expanded() {
        let Some(home) = home_dir() else { return };
        let project = parsed("env_file: ~/.config/shop/.env\n").unwrap();
        assert_eq!(project.env_file, Some(home.join(".config/shop/.env")));
    }

    #[test]
    fn unknown_keys_and_bad_values_are_errors() {
        for bad in ["plugin: [x]\n", "run: { timeout: 5 }\n", "default_plugins: maybe\n", "model: gpt\n"] {
            let error = parsed(bad).unwrap_err();
            assert!(error.to_string().contains("graphrt.yaml"), "{bad}: {error}");
        }
        let error = parsed("run: { max_cost_per_run: -1 }\n").unwrap_err();
        assert!(error.to_string().contains("max_cost_per_run"), "{error}");
        // An empty file is a project config that sets nothing.
        assert_eq!(parsed("").unwrap().plugins, Vec::<PathBuf>::new());
    }

    #[test]
    fn flags_win_over_the_project() {
        let project = parsed(
            "plugins: [plugins]\ndefault_plugins: false\nenv_file: a.env\nmodel: openai/a\n\
                              trust_plugins: [shop]\nrun: { timeout_ms: 5, max_steps: 7 }\n",
        )
        .unwrap();
        let mut services =
            ServiceArgs { env_file: Some(PathBuf::from("flag.env")), timeout_ms: Some(1), ..ServiceArgs::default() };
        services.plugins.dirs.push(PathBuf::from("flag-plugins"));
        services.plugins.trusted.push("shop".into());
        project.apply(&mut services);
        assert_eq!(services.env_file, Some(PathBuf::from("flag.env")));
        assert_eq!(services.timeout_ms, Some(1));
        assert_eq!(services.max_steps, Some(7));
        assert_eq!(services.model.as_deref(), Some("openai/a"));
        assert_eq!(services.plugins.dirs, [PathBuf::from("flag-plugins"), PathBuf::from("/repo/plugins")]);
        assert!(services.plugins.no_default_plugins);
        assert_eq!(services.plugins.trusted, ["shop"]);
    }

    #[test]
    fn the_workflow_folder_comes_before_the_current_directory() {
        let root = std::env::temp_dir().join(format!("graphrt-project-{}", std::process::id()));
        let project = root.join("project");
        let flows = project.join("workflows");
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir_all(&flows).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(project.join("graphrt.yaml"), "plugins: [plugins]\n").unwrap();
        std::fs::write(elsewhere.join("graphrt.yml"), "").unwrap();
        let workflow = flows.join("report.yaml");
        assert_eq!(discover(&workflow, Some(&elsewhere)), Some(project.join("graphrt.yaml")));
        // A relative workflow path is read against the current directory.
        assert_eq!(discover(Path::new("workflows/report.yaml"), Some(&project)), Some(project.join("graphrt.yaml")));
        // No config above the workflow: the current directory's.
        let lone = root.join("lone/flow.yaml");
        assert_eq!(discover(&lone, Some(&elsewhere)), Some(elsewhere.join("graphrt.yml")));
        assert_eq!(find(&workflow, &Lookup::Off).unwrap(), None);
        let named = find(&workflow, &Lookup::File(elsewhere.join("graphrt.yml"))).unwrap().unwrap();
        assert_eq!(named.path, elsewhere.join("graphrt.yml"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_project_cannot_turn_the_yank_check_off_and_is_told_so() {
        let project = parsed("plugin_yank_check: false\nplugins: [plugins]\n").unwrap();
        // The key is read, and nothing of it is kept: no field says it, and applying the project changes nothing.
        assert_eq!(project.plugins, vec![PathBuf::from("/repo/plugins")]);
        let mut plugins = PluginArgs::default();
        project.apply_plugins(&mut plugins);
        assert!(!plugins.no_default_plugins);
    }

    #[cfg(feature = "record")]
    #[test]
    fn recording_is_read_with_its_file_against_the_project_folder() {
        let project = parsed("recording:\n  file: recordings/{workflow}.jsonl\n  mode: auto\n  redact: [email]\n  ignore: [request_id]\n").unwrap();
        let recording = project.recording.unwrap();
        assert_eq!(recording.file, Path::new("/repo/recordings/{workflow}.jsonl"));
        assert_eq!(recording.mode, graphrt_record::Mode::Auto);
        assert_eq!((recording.redact, recording.ignore), (vec!["email".to_owned()], vec!["request_id".to_owned()]));
        assert!(parsed("recording: { file: a.jsonl, mood: replay }\n").is_err(), "unknown keys are errors");
        assert!(parsed("recording: { mode: replay }\n").is_err(), "the file is required");
    }
}
