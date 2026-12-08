//! Plugin discovery and the node registry used by a command.
//!
//! Every command that builds graphs (run, serve, validate, inspect, nodes) loads
//! [`Extensions`] once: the built-in node kinds of this build plus every plugin
//! found in the plugin search paths. Plugins come in three shapes:
//!
//! - a directory with a `graphrt-plugin.{json,yaml}` manifest (`process`, `http`
//!   or `wasm` runtime);
//! - a bare `.wasm` module placed directly in a search path (self-describing);
//! - nothing else: other files are ignored.
//!
//! A plugin that fails to load is reported as a warning and skipped, so one broken
//! plugin in `~/.graphrt/plugins` never breaks unrelated workflows.

#[cfg(any(feature = "plugins", feature = "wasm"))]
use std::path::Path;
use std::path::PathBuf;

use graphrt_core::Registry;
use graphrt_core::tool::ToolRegistry;
use serde::Serialize;

use crate::error::CliError;
use crate::setup;

/// Variables of process plugins, by plugin name (`plugin_env` of the project config).
pub type PluginEnv = std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>;

/// Where to look for plugins.
#[derive(Clone, Debug, Default)]
pub struct PluginOptions {
    /// Extra plugin directories (`--plugins`), searched first.
    pub dirs: Vec<PathBuf>,
    /// Skip `$GRAPHRT_PLUGIN_PATH` and `~/.graphrt/plugins` (`--no-default-plugins`).
    pub no_default: bool,
    /// Plugins the operator trusts (`--trust-plugin`, `$GRAPHRT_TRUSTED_PLUGINS`): only
    /// these may receive plaintext secrets or send host variables as bearer tokens.
    pub trusted: Vec<String>,
    /// What to do with the permissions a process plugin declares (`--plugin-sandbox`,
    /// `$GRAPHRT_PLUGIN_SANDBOX`). `None`: `warn`. Builds without the `plugin-sandbox` feature have no sandbox and ignore it.
    pub sandbox: Option<SandboxChoice>,
    /// Warm process pool of each process plugin (`serve --plugin-pool`).
    pub pool: PluginPool,
    /// WebAssembly plugins with `permissions.network` may reach private
    /// addresses (`--allow-private-network`).
    pub allow_private_network: bool,
    /// Variables a process plugin gets, by plugin name (`plugin_env` of the
    /// project config). Each must be one the plugin's `permissions.env` asks for;
    /// the value wins over the host environment's.
    pub env: PluginEnv,
    /// Prepare the `environment` of process plugins (download and cache their
    /// interpreter and packages) while loading: set by the commands that run
    /// workflows. Without it such plugins load for listings and validation only.
    #[cfg(feature = "plugin-env")]
    pub prepare_environments: bool,
    /// Load the process plugins with an `environment` that a bundle carries
    /// (`--bundle-process-plugins`), see [`Extensions::add_bundle_plugins`].
    #[cfg(feature = "plugin-env")]
    pub bundle_process_plugins: bool,
}

/// How `serve` keeps process plugins warm (`--plugin-pool`, `--plugin-idle`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PluginPool {
    /// Processes kept started per process plugin (0: one, started at its first node).
    pub size: usize,
    /// Stop a pool's processes after this long without a request.
    pub idle_timeout: Option<std::time::Duration>,
}

/// The sandbox mode when `--plugin-sandbox` is not given: `off`, `warn` or `enforce`.
pub const PLUGIN_SANDBOX_ENV: &str = "GRAPHRT_PLUGIN_SANDBOX";

/// The sandbox level when `--plugin-sandbox-level` is not given: `auto` or `guard`.
pub const PLUGIN_SANDBOX_LEVEL_ENV: &str = "GRAPHRT_PLUGIN_SANDBOX_LEVEL";

/// What `--plugin-sandbox` and `--plugin-sandbox-level` ask for. A field that is `None` was not given on the
/// command line, and the environment and the defaults decide.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SandboxChoice {
    /// `--plugin-sandbox`.
    pub mode: Option<graphrt_core::plugin_sandbox::SandboxMode>,
    /// `--plugin-sandbox-level`.
    pub level: Option<graphrt_core::plugin_sandbox::SandboxLevel>,
}

/// Comma-separated plugin names trusted in addition to `--trust-plugin`.
pub const TRUSTED_PLUGINS_ENV: &str = "GRAPHRT_TRUSTED_PLUGINS";

impl PluginOptions {
    /// The sandbox mode: the flag, else `$GRAPHRT_PLUGIN_SANDBOX`, else `warn`.
    pub fn sandbox_mode(&self) -> graphrt_core::plugin_sandbox::SandboxMode {
        use graphrt_core::plugin_sandbox::SandboxMode;
        if let Some(mode) = self.sandbox.and_then(|choice| choice.mode) {
            return mode;
        }
        match std::env::var(PLUGIN_SANDBOX_ENV).map(|value| value.parse::<SandboxMode>()) {
            Ok(Ok(mode)) => return mode,
            Ok(Err(message)) => eprintln!("graphrt: ${PLUGIN_SANDBOX_ENV}: {message}"),
            Err(_) => {}
        }
        SandboxMode::Warn
    }

    /// The sandbox level: the flag, else `$GRAPHRT_PLUGIN_SANDBOX_LEVEL`, else `auto`.
    pub fn sandbox_level(&self) -> graphrt_core::plugin_sandbox::SandboxLevel {
        use graphrt_core::plugin_sandbox::SandboxLevel;
        if let Some(level) = self.sandbox.and_then(|choice| choice.level) {
            return level;
        }
        match std::env::var(PLUGIN_SANDBOX_LEVEL_ENV).map(|value| value.parse::<SandboxLevel>()) {
            Ok(Ok(level)) => return level,
            Ok(Err(message)) => eprintln!("graphrt: ${PLUGIN_SANDBOX_LEVEL_ENV}: {message}"),
            Err(_) => {}
        }
        SandboxLevel::Auto
    }

    /// Trusted plugin names from the options and the environment.
    pub fn trusted_names(&self) -> Vec<String> {
        let mut names = self.trusted.clone();
        if let Ok(list) = std::env::var(TRUSTED_PLUGINS_ENV) {
            names.extend(list.split(',').map(str::trim).filter(|n| !n.is_empty()).map(str::to_owned));
        }
        names
    }
    /// These options, preparing plugin environments (see [`Self::prepare_environments`]).
    #[cfg(feature = "plugin-env")]
    #[must_use]
    pub fn preparing_environments(mut self) -> Self {
        self.prepare_environments = true;
        self
    }

    /// Search paths in priority order.
    pub fn search_paths(&self) -> Vec<PathBuf> {
        let mut paths = self.dirs.clone();
        if !self.no_default {
            paths.extend(default_plugin_paths());
        }
        paths
    }
}

/// `$GRAPHRT_PLUGIN_PATH` entries, then `~/.graphrt/plugins`.
pub fn default_plugin_paths() -> Vec<PathBuf> {
    #[cfg(any(feature = "plugins", feature = "wasm"))]
    {
        graphrt_plugin::default_plugin_paths()
    }
    #[cfg(not(any(feature = "plugins", feature = "wasm")))]
    {
        Vec::new()
    }
}

/// One discovered plugin, for listings.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct PluginSummary {
    pub name: String,
    pub version: String,
    pub description: String,
    /// `process`, `http` or `wasm`.
    pub runtime: String,
    /// Manifest or module path.
    pub path: PathBuf,
    /// Node kinds registered by the plugin.
    pub nodes: Vec<String>,
    /// Tools exposed by the plugin (as provider `<name>`).
    pub tools: Vec<String>,
    /// Why the plugin was skipped, when it failed to load.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Requested permissions that were not granted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// The runtime a process plugin declares in `environment` (e.g. `python 3.12.8`).
    #[cfg(feature = "plugin-env")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
}

/// A loaded plugin that can be disabled while the command runs.
#[cfg(feature = "plugin-yank")]
#[derive(Clone, Debug)]
pub struct WatchedPlugin {
    /// The plugin's name.
    pub name: String,
    /// Its folder.
    pub dir: PathBuf,
    /// What stops it.
    pub revoker: graphrt_plugin::Revoker,
}

/// Node kinds and tools available to one command.
#[derive(Debug, Default)]
pub struct Extensions {
    /// Built-in kinds plus plugin kinds.
    pub registry: Registry,
    /// Tools contributed by plugins (merged with MCP tools by [`setup::services`]).
    pub tools: ToolRegistry,
    /// Every plugin found, including ones that failed to load.
    pub plugins: Vec<PluginSummary>,
    /// Keeps plugin hosts (and their processes) alive for the command's lifetime.
    #[cfg(any(feature = "plugins", feature = "wasm"))]
    hosts: Vec<graphrt_plugin::PluginHost>,
}

impl Extensions {
    /// Built-in node kinds only.
    pub fn builtin() -> Self {
        Self { registry: setup::builtin_registry(), ..Self::default() }
    }

    /// Built-in kinds plus every plugin found in `options`' search paths.
    pub fn load(options: &PluginOptions) -> Result<Self, CliError> {
        #[allow(unused_mut)]
        let mut ext = Self::builtin();
        #[cfg(any(feature = "plugins", feature = "wasm"))]
        {
            let paths = options.search_paths();
            let trusted = options.trusted_names();
            let discovery = graphrt_plugin::discover_all(&paths);
            for manifest in &discovery.found {
                ext.add_manifest(manifest, &trusted, options);
            }
            // A disabled plugin (yanked as malware, or switched off by its owner) is not loaded, and says why.
            for disabled in &discovery.disabled {
                ext.plugins.push(PluginSummary {
                    name: manifest_name(&disabled.manifest),
                    path: disabled.manifest.clone(),
                    error: Some(crate::terminal_text::clean(&disabled.explanation)),
                    ..PluginSummary::default()
                });
            }
            for name in options.env.keys() {
                if !ext.plugins.iter().any(|p| &p.name == name) {
                    eprintln!("warning: plugin_env names plugin `{name}`, which is not installed");
                }
            }
            #[cfg(feature = "wasm")]
            for module in bare_wasm_modules(&paths) {
                ext.add_bare_wasm(&module);
            }
            for plugin in &ext.plugins {
                if let Some(error) = &plugin.error {
                    eprintln!("warning: plugin `{}` skipped: {error}", plugin.name);
                }
                for warning in &plugin.warnings {
                    eprintln!("warning: {warning}");
                }
            }
        }
        #[cfg(not(any(feature = "plugins", feature = "wasm")))]
        if !options.dirs.is_empty() {
            return Err(CliError::usage("`--plugins` requires a build with the `plugins` or `wasm` feature"));
        }
        Ok(ext)
    }

    /// The loaded plugins that a check of the marketplace's yanks can disable while the command runs (`graphrt serve`).
    #[cfg(feature = "plugin-yank")]
    pub fn watched(&self) -> Vec<WatchedPlugin> {
        self.hosts
            .iter()
            .flat_map(|host| {
                let revoker = host.revoker();
                host.plugins().into_iter().map(move |info| WatchedPlugin {
                    name: info.name,
                    dir: info.dir,
                    revoker: revoker.clone(),
                })
            })
            .collect()
    }

    /// Starts every loaded process / HTTP plugin now, each on its own task,
    /// instead of at its first node (see [`graphrt_plugin::PluginHost::prewarm`]).
    /// Needs a Tokio runtime.
    pub fn prewarm_plugins(&self) {
        #[cfg(any(feature = "plugins", feature = "wasm"))]
        for host in &self.hosts {
            graphrt_core::task::spawn(host.prewarm());
        }
    }

    /// Names of the loaded plugins that would serve a node without starting a
    /// process first (see [`graphrt_plugin::PluginHost::warm_plugins`]).
    pub fn warm_plugins(&self) -> Vec<String> {
        #[cfg(any(feature = "plugins", feature = "wasm"))]
        {
            self.hosts.iter().flat_map(graphrt_plugin::PluginHost::warm_plugins).collect()
        }
        #[cfg(not(any(feature = "plugins", feature = "wasm")))]
        {
            Vec::new()
        }
    }

    /// Successfully loaded plugins.
    pub fn loaded(&self) -> impl Iterator<Item = &PluginSummary> {
        self.plugins.iter().filter(|p| p.error.is_none())
    }

    /// Load the process plugins with an `environment` that the bundle at `path`
    /// carries, when `options.bundle_process_plugins` allows it: each is extracted
    /// to a private directory, its environment prepared and its nodes and tools
    /// registered like a plugin of the host. Other plugins of the bundle are left
    /// to [`crate::bundle_cmd::bundle_parts`] (WebAssembly) or are not loaded.
    ///
    /// @throws CliError - when the bundle cannot be opened, or a plugin it
    ///   carries fails to load (the bundle's workflows need it).
    #[cfg(all(feature = "plugin-env", feature = "bundle"))]
    pub fn add_bundle_plugins(
        &mut self,
        path: &Path,
        trust: &[String],
        options: &PluginOptions,
    ) -> Result<(), CliError> {
        if !options.bundle_process_plugins {
            return Ok(());
        }
        let bundle = crate::bundle_cmd::open(path, trust)?;
        let provisioned: Vec<String> =
            bundle.manifest().requires.plugins.iter().filter(|p| p.is_provisioned()).map(|p| p.name.clone()).collect();
        if provisioned.is_empty() {
            return Ok(());
        }
        let fingerprint = graphrt_bundle::sha256_hex(bundle.manifest_bytes());
        let label = format!("plugins-{}", fingerprint.get(..16).unwrap_or(&fingerprint));
        let dir = crate::bundle_cmd::create_private_dir(&label)?;
        let trusted = options.trusted_names();
        let options = options.clone().preparing_environments();
        for name in provisioned {
            // Host plugins win: a plugin already loaded under this name keeps its kinds.
            if self.loaded().any(|p| p.name == name) {
                eprintln!("bundle: plugin `{name}` is installed on the host, using that one");
                continue;
            }
            let plugin_dir = bundle
                .extract_plugin(&name, &dir)
                .map_err(|e| CliError::invalid(format!("{}: {e}", path.display())))?;
            let Some(manifest) = graphrt_plugin::manifest_in(&plugin_dir) else {
                return Err(CliError::invalid(format!("{}: plugin `{name}` has no manifest", path.display())));
            };
            self.add_manifest(&manifest, &trusted, &options);
            if let Some(error) = self.plugins.last().and_then(|p| p.error.clone()) {
                return Err(CliError::invalid(format!("{}: bundle plugin `{name}`: {error}", path.display())));
            }
            eprintln!("bundle: loaded process plugin `{name}`");
        }
        Ok(())
    }

    #[cfg(any(feature = "plugins", feature = "wasm"))]
    fn add_manifest(&mut self, manifest: &Path, trusted: &[String], options: &PluginOptions) {
        let pool = options.pool;
        let mut summary = PluginSummary { path: manifest.to_path_buf(), ..PluginSummary::default() };
        // One host per plugin: a failing plugin never leaves another half-registered.
        #[allow(unused_mut)]
        let mut host = graphrt_plugin::PluginHost::new().with_trusted(trusted.iter().cloned());
        #[cfg(feature = "plugin-sandbox")]
        {
            host = host
                .with_sandbox(options.sandbox_mode(), sandbox_backend(options.sandbox_mode(), options.sandbox_level()));
        }
        #[cfg(feature = "plugins")]
        {
            host = host.with_pool(graphrt_plugin::PoolConfig { size: pool.size, idle_timeout: pool.idle_timeout });
        }
        #[cfg(not(feature = "plugins"))]
        let _ = pool;
        #[cfg(feature = "plugin-env")]
        if options.prepare_environments {
            match environment_provider() {
                Ok(provider) => host = host.with_environments(provider),
                Err(e) => {
                    summary.error = Some(e);
                    self.plugins.push(summary);
                    return;
                }
            }
        }
        #[cfg(feature = "wasm")]
        {
            let loader = crate::wasm_loader::WasmLoader::default().with_private_network(options.allow_private_network);
            host = host.with_loader(std::sync::Arc::new(loader));
        }
        let loaded = graphrt_plugin::LoadedManifest::from_path(manifest)
            .and_then(|plugin| with_project_env(plugin, &options.env));
        let info = match loaded.and_then(|plugin| host.add(plugin)) {
            Ok(info) => info,
            Err(e) => {
                summary.name = manifest_name(manifest);
                summary.error = Some(e.to_string());
                self.plugins.push(summary);
                return;
            }
        };
        summary.name.clone_from(&info.name);
        summary.version.clone_from(&info.version);
        summary.description.clone_from(&info.description);
        summary.runtime.clone_from(&info.runtime);
        summary.tools.clone_from(&info.tools);
        summary.warnings.clone_from(&info.warnings);
        #[cfg(feature = "plugin-env")]
        summary.environment.clone_from(&info.environment);
        // Register into copies so a failure leaves the command's registry untouched.
        let mut registry = self.registry.clone();
        let mut tools = self.tools.clone();
        match host.register(&mut registry, &mut tools) {
            Ok(()) => {
                let source = format!("plugin:{}", info.name);
                summary.nodes =
                    registry.descriptors().into_iter().filter(|d| d.source == source).map(|d| d.kind).collect();
                self.registry = registry;
                self.tools = tools;
                self.hosts.push(host);
            }
            Err(e) => summary.error = Some(e.to_string()),
        }
        self.plugins.push(summary);
    }

    #[cfg(feature = "wasm")]
    fn add_bare_wasm(&mut self, module: &Path) {
        let mut summary = PluginSummary {
            path: module.to_path_buf(),
            runtime: "wasm".into(),
            name: module.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            ..PluginSummary::default()
        };
        match graphrt_wasm::WasmPlugin::load_file(module, graphrt_wasm::WasmLimits::default()) {
            Ok(plugin) => {
                let manifest = plugin.manifest();
                summary.name.clone_from(&manifest.name);
                summary.version.clone_from(&manifest.version);
                summary.description.clone_from(&manifest.description);
                // `register` refuses kinds that already exist (built-ins or other plugins).
                match plugin.register(&mut self.registry) {
                    Ok(()) => summary.nodes = plugin.descriptors().into_iter().map(|d| d.kind).collect(),
                    Err(e) => summary.error = Some(e.to_string()),
                }
            }
            Err(e) => summary.error = Some(e.to_string()),
        }
        self.plugins.push(summary);
    }
}

/// The provider every plugin host of this process shares: one runtime directory,
/// and one preparation at a time.
/// The plugin's name: the folder of its manifest (what [`graphrt_plugin::discover`]
/// and the manifest check require it to be).
#[cfg(any(feature = "plugins", feature = "wasm"))]
fn manifest_name(manifest: &Path) -> String {
    manifest.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Gives a process plugin the variables of `plugin_env`: each goes into the
/// manifest's fixed `env`, so it reaches the process even though graphrt starts
/// plugins with a clean environment.
///
/// @throws PluginError - when the plugin is not a process plugin or a variable
///   is not one its `permissions.env` asks for (a typo would otherwise pass).
#[cfg(any(feature = "plugins", feature = "wasm"))]
pub fn with_project_env(
    mut plugin: graphrt_plugin::LoadedManifest,
    env: &PluginEnv,
) -> Result<graphrt_plugin::LoadedManifest, graphrt_plugin::PluginError> {
    let name = plugin.manifest.name.clone();
    let Some(variables) = env.get(&name).filter(|v| !v.is_empty()) else { return Ok(plugin) };
    let requested = plugin.manifest.permissions.env.clone();
    let graphrt_plugin::Runtime::Process(process) = &mut plugin.manifest.runtime else {
        return Err(graphrt_plugin::PluginError::Manifest(format!(
            "plugin_env of the project config: `{name}` is not a process plugin"
        )));
    };
    for (variable, value) in variables {
        if !requested.iter().any(|asked| asked == variable) {
            return Err(graphrt_plugin::PluginError::Manifest(format!(
                "plugin_env of the project config: plugin `{name}` does not ask for `{variable}` \
                 (its permissions.env: {})",
                if requested.is_empty() { "none".to_owned() } else { requested.join(", ") }
            )));
        }
        process.env.insert(variable.clone(), value.clone());
    }
    Ok(plugin)
}

#[cfg(feature = "plugin-env")]
fn environment_provider() -> Result<std::sync::Arc<dyn graphrt_plugin::EnvironmentProvider>, String> {
    static PROVIDER: std::sync::OnceLock<Result<std::sync::Arc<crate::plugin_env::UvEnvironments>, String>> =
        std::sync::OnceLock::new();
    let provider = PROVIDER.get_or_init(|| crate::plugin_env::UvEnvironments::from_env().map(std::sync::Arc::new));
    match provider {
        Ok(provider) => Ok(provider.clone()),
        Err(e) => Err(e.clone()),
    }
}

/// `.wasm` files directly inside each search path (or a path that is a `.wasm` file).
#[cfg(feature = "wasm")]
fn bare_wasm_modules(paths: &[PathBuf]) -> Vec<PathBuf> {
    let is_wasm = |p: &Path| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("wasm");
    let mut found = Vec::new();
    for path in paths {
        if is_wasm(path) {
            found.push(path.clone());
            continue;
        }
        // A plugin directory (`--plugins <dir with graphrt-plugin.json>`): its module
        // belongs to the manifest, which loads it with its permissions.
        if graphrt_plugin::manifest_in(path).is_some() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(path) else { continue };
        let mut modules: Vec<PathBuf> =
            entries.filter_map(Result::ok).map(|e| e.path()).filter(|p| is_wasm(p)).collect();
        modules.sort_unstable();
        found.extend(modules);
    }
    found
}

/// Add a hint to "unknown node type" errors pointing at plugin tooling.
pub fn explain_unknown_kind(message: String) -> String {
    if message.contains("unknown node type") {
        format!(
            "{message}\n  hint: install the plugin providing it (`graphrt plugin install <dir|git-url>`), \
             point `--plugins <dir>` at it, or check `graphrt nodes` for available kinds"
        )
    } else {
        message
    }
}

#[cfg(all(test, feature = "wasm"))]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn project_env_reaches_only_variables_the_plugin_asks_for() {
        let dir = std::env::temp_dir().join(format!("graphrt-plugin-env-{}", std::process::id()));
        let plugin_dir = dir.join("shop");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        let manifest = plugin_dir.join("graphrt-plugin.json");
        std::fs::write(
            &manifest,
            r#"{"name":"shop","version":"0.1.0","runtime":"process","command":"node","args":["plugin.mjs"],
                "permissions":{"env":["SHOP_DIR"]},"nodes":[]}"#,
        )
        .unwrap();
        let load = || graphrt_plugin::LoadedManifest::from_path(&manifest).unwrap();
        let env = |name: &str, variable: &str| {
            PluginEnv::from([(name.to_owned(), [(variable.to_owned(), "/srv/shop".to_owned())].into())])
        };
        let given = with_project_env(load(), &env("shop", "SHOP_DIR")).unwrap();
        let graphrt_plugin::Runtime::Process(process) = &given.manifest.runtime else { panic!("process") };
        assert_eq!(process.env.get("SHOP_DIR").map(String::as_str), Some("/srv/shop"));
        // Another plugin's variables are not this one's.
        let other = with_project_env(load(), &env("other", "SHOP_DIR")).unwrap();
        let graphrt_plugin::Runtime::Process(process) = &other.manifest.runtime else { panic!("process") };
        assert!(process.env.is_empty());
        let error = with_project_env(load(), &env("shop", "SHOP_DIRS")).unwrap_err().to_string();
        assert!(error.contains("does not ask for `SHOP_DIRS`") && error.contains("SHOP_DIR"), "{error}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(feature = "plugins")]
    #[test]
    fn a_disabled_plugin_is_not_loaded_and_says_why_without_anything_a_terminal_acts_on() {
        let base = std::env::temp_dir().join(format!("graphrt-disabled-{}", std::process::id()));
        let root = base.join("plugins");
        let _ = std::fs::remove_dir_all(&base);
        for name in ["good", "bad", "mine", "marked"] {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("graphrt-plugin.json"),
                format!(
                    r#"{{"name":"{name}","version":"1.2.0","runtime":"process","command":"node","args":["plugin.mjs"],"nodes":[]}}"#
                ),
            )
            .unwrap();
        }
        // A person put a file in `marked`: every build honours it.
        std::fs::write(root.join("marked").join(".graphrt-disabled"), "off").unwrap();
        // A rule disabled `bad` (with a time field that holds an escape sequence and a bidi control: it is a local file,
        // and still it is cleaned), the owner disabled `mine`. Both are in graphrt's own state, next to `plugins`.
        #[cfg(feature = "plugin-yank")]
        {
            let state = base.join("plugins-state");
            std::fs::create_dir_all(&state).unwrap();
            std::fs::write(
                state.join("bad.json"),
                "{\"disabled\":{\"class\":\"malware\",\"source\":\"auto\",\"version\":\"1.2.0\",\"head_seq\":7,\"time\":\"2026-12-02T00:00:00Z\\u001b[2J\\u202e\"}}",
            )
            .unwrap();
            std::fs::write(
                state.join("mine.json"),
                r#"{"disabled":{"class":"malware","source":"user","version":"1.2.0","head_seq":1,"time":""}}"#,
            )
            .unwrap();
        }
        let options = PluginOptions { dirs: vec![root.clone()], no_default: true, ..PluginOptions::default() };
        let extensions = Extensions::load(&options).unwrap();
        let by_name = |name: &str| {
            extensions.plugins.iter().find(|plugin| plugin.name == name).unwrap_or_else(|| panic!("{name}"))
        };
        assert!(by_name("good").error.is_none(), "{:?}", by_name("good").error);
        assert!(by_name("marked").error.clone().unwrap().contains("delete the file"));
        #[cfg(feature = "plugin-yank")]
        {
            let bad = by_name("bad").error.clone().unwrap();
            assert!(
                bad.contains("disabled automatically")
                    && bad.contains("malware")
                    && bad.contains("1.2.0")
                    && bad.contains("head 7"),
                "{bad}"
            );
            assert!(!bad.chars().any(crate::terminal_text::unsafe_char), "{bad:?}");
            let mine = by_name("mine").error.clone().unwrap();
            assert!(mine.contains("disabled by you") && mine.contains("plugins-state"), "{mine}");
        }
        // None of them registered a node kind or started a process: only the good one is a loaded plugin (and, without
        // the `plugin-yank` feature, the two that only graphrt's state disables, which that build does not read).
        let loaded: Vec<String> = extensions.loaded().map(|plugin| plugin.name.clone()).collect();
        #[cfg(feature = "plugin-yank")]
        assert_eq!(loaded, vec!["good".to_owned()]);
        #[cfg(not(feature = "plugin-yank"))]
        assert!(loaded.contains(&"good".to_owned()) && !loaded.contains(&"marked".to_owned()), "{loaded:?}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_plugin_directory_does_not_also_count_as_bare_modules() {
        let root = std::env::temp_dir().join(format!("graphrt-bare-wasm-{}", std::process::id()));
        let plugin = root.join("text-tools");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(root.join("loose.wasm"), b"\0asm").unwrap();
        std::fs::write(plugin.join("text_tools.wasm"), b"\0asm").unwrap();
        std::fs::write(plugin.join("graphrt-plugin.json"), b"{}").unwrap();
        assert_eq!(bare_wasm_modules(std::slice::from_ref(&root)), vec![root.join("loose.wasm")]);
        assert!(bare_wasm_modules(&[plugin]).is_empty(), "the module belongs to the manifest");
        std::fs::remove_dir_all(&root).unwrap();
    }
}

/// The backend that confines process plugins on this machine, if the executable can be its own helper.
#[cfg(feature = "plugin-sandbox")]
fn sandbox_backend(
    mode: graphrt_core::plugin_sandbox::SandboxMode,
    level: graphrt_core::plugin_sandbox::SandboxLevel,
) -> Option<std::sync::Arc<dyn graphrt_plugin::PluginSandbox>> {
    crate::plugin_sandbox::ProcessSandbox::new().ok().map(|s| std::sync::Arc::new(s.with_policy(mode, level)) as _)
}
