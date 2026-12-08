//! The plugin host: loads manifests and registers plugin nodes and tools.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use graphrt_core::catalog::NodeDescriptor;
use graphrt_core::node::{NodeFactory, Registry};
use graphrt_core::tool::{ToolRegistry, ToolRuntime, ToolSpec};

use crate::discover::discover;
use crate::error::PluginError;
use crate::manifest::{LoadedManifest, Runtime, manifest_in};
use crate::node::{PluginShared, PluginTools, build_node};
#[cfg(feature = "sandbox")]
use crate::sandbox::{PluginSandbox, SandboxDecision, SandboxSetup};
use crate::transport::Transport;
#[cfg(feature = "sandbox")]
use graphrt_core::plugin_sandbox::SandboxMode;

/// What a [`PluginLoader`] produces for one plugin.
#[derive(Default)]
pub struct LoadedPlugin {
    /// Node kinds with their factories.
    pub nodes: Vec<NodeEntry>,
    /// Tools, registered under the plugin name.
    pub tools: Option<Arc<dyn ToolRuntime>>,
}

impl fmt::Debug for LoadedPlugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kinds: Vec<&str> = self.nodes.iter().map(|(d, _)| d.kind.as_str()).collect();
        f.debug_struct("LoadedPlugin").field("nodes", &kinds).field("tools", &self.tools.is_some()).finish()
    }
}

/// Executes plugins of a custom runtime (e.g. `wasm`).
pub trait PluginLoader: Send + Sync + fmt::Debug {
    /// Runtime name handled by this loader, as written in manifests.
    fn runtime(&self) -> &str;
    /// Load the plugin described by `plugin`.
    fn load(&self, plugin: &LoadedManifest) -> Result<LoadedPlugin, PluginError>;
}

/// Summary of a loaded plugin (for `plugin list` style output).
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct PluginInfo {
    pub name: String,
    pub version: String,
    pub description: String,
    pub runtime: String,
    pub dir: PathBuf,
    pub nodes: Vec<String>,
    pub tools: Vec<String>,
    /// Effective permissions (requested permissions the host did not grant are off).
    pub permissions: crate::manifest::Permissions,
    /// Whether the operator trusts this plugin (see [`PluginHost::trust`]).
    pub trusted: bool,
    /// Requested permissions that were not granted, and similar notes for operators.
    pub warnings: Vec<String>,
    /// The runtime a process plugin declares in `environment` (e.g. `python 3.12.8`).
    #[cfg(feature = "environments")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
}

/// A node kind with its factory.
type NodeEntry = (NodeDescriptor, NodeFactory);

struct Entry {
    plugin: LoadedManifest,
    shared: Option<Arc<PluginShared>>,
    trusted: bool,
    warnings: Vec<String>,
}

/// Loads plugins and registers them into a [`Registry`] and [`ToolRegistry`].
///
/// Permissions in a manifest are *requests*. Plaintext secrets and HTTP bearer
/// tokens taken from the host environment are only granted to plugins the
/// operator trusts by name ([`PluginHost::trust`]); a manifest cannot grant them
/// to itself.
#[derive(Default)]
pub struct PluginHost {
    entries: Vec<Entry>,
    loaders: HashMap<String, Arc<dyn PluginLoader>>,
    trusted: std::collections::HashSet<String>,
    #[cfg(feature = "process")]
    pool: crate::pool::PoolConfig,
    #[cfg(feature = "environments")]
    environments: Option<Arc<dyn crate::environment::EnvironmentProvider>>,
    #[cfg(feature = "yank-disable")]
    revoker: crate::revoke::Revoker,
    /// `None`: not set, which is [`SandboxMode::Off`] (the mode's own default is for the CLI).
    #[cfg(feature = "sandbox")]
    sandbox_mode: Option<SandboxMode>,
    #[cfg(feature = "sandbox")]
    sandbox: Option<Arc<dyn PluginSandbox>>,
}

impl fmt::Debug for PluginHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.entries.iter().map(|e| e.plugin.manifest.name.as_str()).collect();
        let loaders: Vec<&String> = self.loaders.keys().collect();
        f.debug_struct("PluginHost").field("plugins", &names).field("loaders", &loaders).finish()
    }
}

impl PluginHost {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a loader for a custom runtime (e.g. `wasm`).
    pub fn with_loader(mut self, loader: Arc<dyn PluginLoader>) -> Self {
        self.loaders.insert(loader.runtime().to_owned(), loader);
        self
    }

    /// Keep process plugins loaded after this call warm in a
    /// [`crate::ProcessPool`] of `config.size` processes each (`size: 0`, the
    /// default, keeps one process started at the first request). Each pooled
    /// process costs the plugin's resident memory (a Node.js host ~40 MiB).
    #[cfg(feature = "process")]
    pub fn with_pool(mut self, config: crate::pool::PoolConfig) -> Self {
        self.pool = config;
        self
    }

    /// Prepare the `environment` of process plugins added after this call with
    /// `provider` (download and cache the interpreter and packages). Without a
    /// provider such plugins load, so their nodes can be listed and validated,
    /// but they do not start.
    #[cfg(feature = "environments")]
    pub fn with_environments(mut self, provider: Arc<dyn crate::environment::EnvironmentProvider>) -> Self {
        self.environments = Some(provider);
        self
    }

    /// Run the environment provider for `plugin` when it declares an environment.
    #[cfg(feature = "environments")]
    fn prepare_environment(&self, plugin: &mut LoadedManifest) -> Result<(), PluginError> {
        let Some(provider) = &self.environments else { return Ok(()) };
        let snapshot = plugin.clone();
        if let Runtime::Process(process) = &mut plugin.manifest.runtime
            && let Some(environment) = &process.environment
        {
            let python = provider.prepare(&snapshot, environment).map_err(|message| PluginError::Runtime {
                plugin: snapshot.manifest.name.clone(),
                message: format!("cannot prepare its {} environment: {message}", environment.label()),
            })?;
            process.prepared = Some(python);
        }
        Ok(())
    }

    /// Set what the host does with the permissions process plugins declare
    /// (see [`SandboxMode`]) and the backend that enforces them. Without a
    /// backend, a plugin that declares permissions loads with a warning, or is
    /// refused in [`SandboxMode::Enforce`]. Call before loading. The default
    /// is [`SandboxMode::Off`]: a library host opts in.
    #[cfg(feature = "sandbox")]
    pub fn with_sandbox(mut self, mode: SandboxMode, backend: Option<Arc<dyn PluginSandbox>>) -> Self {
        self.sandbox_mode = Some(mode);
        self.sandbox = backend;
        self
    }

    /// Trust the plugin named `name`: it may receive plaintext secrets and HTTP
    /// bearer tokens when its manifest requests them. Call before loading.
    pub fn trust(mut self, name: impl Into<String>) -> Self {
        self.trusted.insert(name.into());
        self
    }

    /// Trust several plugins by name (see [`PluginHost::trust`]).
    pub fn with_trusted<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.trusted.extend(names.into_iter().map(Into::into));
        self
    }

    /// Apply the host's grants to `plugin`'s requested permissions.
    fn apply_policy(&self, plugin: &mut LoadedManifest) -> Result<(bool, Vec<String>), PluginError> {
        let name = plugin.manifest.name.clone();
        let trusted = self.trusted.contains(&name);
        let mut warnings = Vec::new();
        if plugin.manifest.permissions.wants_plaintext_secrets() && !trusted {
            plugin.manifest.permissions.secrets = false;
            #[cfg(feature = "sandbox")]
            plugin.manifest.permissions.secret_names.clear();
            warnings.push(format!(
                "plugin `{name}` requests plaintext secrets; they stay masked unless the plugin is trusted \
                 (e.g. `--trust-plugin {name}`)"
            ));
        }
        #[cfg(feature = "sandbox")]
        self.apply_sandbox(plugin, &mut warnings)?;
        if let Runtime::Http(h) = &plugin.manifest.runtime
            && let Some(var) = &h.bearer_token_env
            && !trusted
        {
            return Err(PluginError::Manifest(format!(
                "plugin `{name}`: sending host variable `{var}` as a bearer token requires trusting the \
                         plugin (e.g. `--trust-plugin {name}`)"
            )));
        }
        Ok((trusted, warnings))
    }

    /// Decide how the process of `plugin` is started under the host's sandbox
    /// mode: through the backend, unconfined with a warning, or not at all.
    #[cfg(feature = "sandbox")]
    fn apply_sandbox(&self, plugin: &mut LoadedManifest, warnings: &mut Vec<String>) -> Result<(), PluginError> {
        let Runtime::Process(process) = &mut plugin.manifest.runtime else { return Ok(()) };
        let name = &plugin.manifest.name;
        let decision = crate::sandbox::decide(
            self.sandbox_mode.unwrap_or(SandboxMode::Off),
            self.sandbox.as_deref(),
            name,
            &plugin.manifest.permissions,
        );
        match decision {
            SandboxDecision::Refuse(message) => return Err(PluginError::Manifest(message)),
            SandboxDecision::Unconfined(warning) => warnings.extend(warning),
            SandboxDecision::Confined(limits) => {
                process.sandbox = self.sandbox.clone().map(SandboxSetup::new);
                warnings.extend(limits.into_iter().map(|limit| format!("plugin `{name}`: {limit}")));
            }
        }
        Ok(())
    }

    /// Load the plugin whose manifest is at `manifest_path`.
    pub fn load(&mut self, manifest_path: &Path) -> Result<PluginInfo, PluginError> {
        let plugin = LoadedManifest::from_path(manifest_path)?;
        self.add(plugin)
    }

    /// Load a plugin directory, or every plugin directly inside `dir`.
    pub fn load_dir(&mut self, dir: &Path) -> Result<Vec<PluginInfo>, PluginError> {
        if let Some(manifest) = manifest_in(dir) {
            return self.load(&manifest).map(|i| vec![i]);
        }
        self.load_dirs(&[dir.to_path_buf()])
    }

    /// Load every plugin found under `paths` (see [`crate::discover`]).
    pub fn load_dirs(&mut self, paths: &[PathBuf]) -> Result<Vec<PluginInfo>, PluginError> {
        discover(paths).iter().map(|m| self.load(m)).collect()
    }

    /// Add an already-parsed plugin.
    pub fn add(&mut self, mut plugin: LoadedManifest) -> Result<PluginInfo, PluginError> {
        let name = plugin.manifest.name.clone();
        if self.entries.iter().any(|e| e.plugin.manifest.name == name) {
            return Err(PluginError::DuplicatePlugin(name));
        }
        let (trusted, warnings) = self.apply_policy(&mut plugin)?;
        #[cfg(feature = "environments")]
        self.prepare_environment(&mut plugin)?;
        let transport = self.make_transport(&plugin)?;
        #[cfg(feature = "yank-disable")]
        let transport = transport.map(|t| self.revoker.wrap(&name, t));
        let shared = transport.map(|t| Arc::new(PluginShared::new(&plugin.manifest, t)));
        let entry = Entry { plugin, shared, trusted, warnings };
        let summary = info(&entry);
        self.entries.push(entry);
        Ok(summary)
    }

    /// Add a plugin reachable over an existing transport (e.g. an in-process
    /// [`crate::IoTransport`]). `plugin.manifest.runtime` is ignored.
    pub fn add_with_transport(
        &mut self,
        mut plugin: LoadedManifest,
        transport: Arc<dyn Transport>,
    ) -> Result<PluginInfo, PluginError> {
        plugin.manifest.validate()?;
        let name = plugin.manifest.name.clone();
        if self.entries.iter().any(|e| e.plugin.manifest.name == name) {
            return Err(PluginError::DuplicatePlugin(name));
        }
        let (trusted, warnings) = self.apply_policy(&mut plugin)?;
        #[cfg(feature = "yank-disable")]
        let transport = self.revoker.wrap(&name, transport);
        let shared = Some(Arc::new(PluginShared::new(&plugin.manifest, transport)));
        let entry = Entry { plugin, shared, trusted, warnings };
        let summary = info(&entry);
        self.entries.push(entry);
        Ok(summary)
    }

    /// What disables a plugin of this host while it runs (see [`crate::Revoker`]).
    #[cfg(feature = "yank-disable")]
    pub fn revoker(&self) -> crate::revoke::Revoker {
        self.revoker.clone()
    }

    /// Loaded plugins.
    pub fn plugins(&self) -> Vec<PluginInfo> {
        self.entries.iter().map(info).collect()
    }

    /// Descriptors of every plugin node (for catalogs).
    pub fn descriptors(&self) -> Vec<NodeDescriptor> {
        self.entries.iter().flat_map(|e| e.plugin.manifest.nodes.iter().map(|d| described(d, &e.plugin))).collect()
    }

    /// Start every process/HTTP plugin and apply node and tool lists returned by
    /// `initialize` (when a plugin returns them). Call before [`PluginHost::register`].
    pub async fn refresh(&mut self) -> Result<(), PluginError> {
        let clock = graphrt_core::node::default_clock();
        for entry in &mut self.entries {
            let Some(shared) = entry.shared.clone() else { continue };
            let name = entry.plugin.manifest.name.clone();
            let init = shared
                .transport
                .initialize(&clock)
                .await
                .map_err(|e| PluginError::Runtime { plugin: name.clone(), message: e.to_string() })?;
            let mut manifest = entry.plugin.manifest.clone();
            if let Some(nodes) = init.get("nodes").filter(|n| !n.is_null()) {
                manifest.nodes = serde_json::from_value(nodes.clone()).map_err(|e| {
                    PluginError::Manifest(format!("plugin `{name}`: invalid nodes from initialize: {e}"))
                })?;
            }
            if let Some(tools) = init.get("tools").filter(|t| !t.is_null()) {
                let listed = serde_json::from_value::<Vec<ToolSpec>>(tools.clone()).map_err(|e| {
                    PluginError::Manifest(format!("plugin `{name}`: invalid tools from initialize: {e}"))
                })?;
                manifest.tools = with_declared_effects(listed, &manifest.tools);
            }
            manifest.validate()?;
            entry.plugin.manifest = manifest;
            entry.shared = Some(Arc::new(PluginShared::new(&entry.plugin.manifest, shared.transport.clone())));
        }
        Ok(())
    }

    /// Start every process / HTTP plugin now (its `initialize` handshake)
    /// instead of at its first node. For a process started because work is on
    /// its way (an agent woken by a gateway request), the plugins start while
    /// that request is routed instead of after it. A failure is left to the
    /// first call, which starts the plugin again (after its usual backoff).
    pub fn prewarm(&self) -> futures::future::BoxFuture<'static, ()> {
        let transports: Vec<Arc<dyn Transport>> = self
            .entries
            .iter()
            .filter_map(|entry| entry.shared.as_ref().map(|shared| shared.transport.clone()))
            .collect();
        Box::pin(async move {
            let clock = graphrt_core::node::default_clock();
            // One after another: a host holds one plugin in practice, and a
            // join over them costs more binary than it saves time.
            for transport in transports {
                let _outcome_left_to_first_call = transport.initialize(&clock).await;
            }
        })
    }

    /// Names of the plugins that would serve a request without starting a
    /// process now (in-process and HTTP plugins always do).
    pub fn warm_plugins(&self) -> Vec<String> {
        let warm = |entry: &&Entry| entry.shared.as_ref().is_none_or(|shared| shared.transport.is_warm());
        self.entries.iter().filter(warm).map(|entry| entry.plugin.manifest.name.clone()).collect()
    }

    /// Transport for built-in runtimes; `None` for runtimes handled by a loader.
    fn make_transport(&self, plugin: &LoadedManifest) -> Result<Option<Arc<dyn Transport>>, PluginError> {
        #[cfg(feature = "process")]
        if let Runtime::Process(p) = &plugin.manifest.runtime
            && self.pool.enabled()
        {
            return Ok(Some(Arc::new(crate::pool::ProcessPool::new(plugin, p, self.pool))));
        }
        make_transport(plugin)
    }

    /// Register every plugin's nodes into `registry` and tools into `tools`.
    /// Fails on node kinds that are already registered (plugins never replace
    /// built-in or other plugins' nodes).
    pub fn register(&self, registry: &mut Registry, tools: &mut ToolRegistry) -> Result<(), PluginError> {
        for entry in &self.entries {
            let name = &entry.plugin.manifest.name;
            let (nodes, tool_runtime): (Vec<NodeEntry>, Option<Arc<dyn ToolRuntime>>) = match &entry.shared {
                Some(shared) => {
                    let nodes = entry
                        .plugin
                        .manifest
                        .nodes
                        .iter()
                        .map(|d| {
                            let descriptor = described(d, &entry.plugin);
                            let shared = shared.clone();
                            let for_factory = descriptor.clone();
                            let factory: NodeFactory = Arc::new(move |doc| build_node(&shared, &for_factory, doc));
                            (descriptor, factory)
                        })
                        .collect();
                    let has_tools = !shared.tools.is_empty();
                    let tools: Option<Arc<dyn ToolRuntime>> =
                        has_tools.then(|| Arc::new(PluginTools { shared: shared.clone() }) as Arc<dyn ToolRuntime>);
                    (nodes, tools)
                }
                // An MCP preset has no code: the host that installed it connects the
                // server through its MCP client, so there is nothing to register here.
                #[cfg(feature = "mcp-presets")]
                None if matches!(entry.plugin.manifest.runtime, Runtime::Mcp(_)) => continue,
                None => {
                    let runtime = entry.plugin.manifest.runtime.name();
                    let loader = self
                        .loaders
                        .get(runtime)
                        .ok_or_else(|| PluginError::NoLoader { plugin: name.clone(), runtime: runtime.to_owned() })?;
                    let loaded = loader.load(&entry.plugin)?;
                    check_loader_kinds(&entry.plugin.manifest, &loaded.nodes)?;
                    let nodes = loaded.nodes.into_iter().map(|(d, f)| (described(&d, &entry.plugin), f)).collect();
                    (nodes, loaded.tools)
                }
            };
            for (descriptor, _) in &nodes {
                if registry.contains(&descriptor.kind) {
                    return Err(PluginError::KindConflict { plugin: name.clone(), kind: descriptor.kind.clone() });
                }
            }
            for (descriptor, factory) in nodes {
                registry.register_described(descriptor, move |doc| factory(doc));
            }
            if let Some(runtime) = tool_runtime {
                if tools.get(name).is_some() {
                    return Err(PluginError::Runtime {
                        plugin: name.clone(),
                        message: format!("a tool provider named `{name}` is already registered"),
                    });
                }
                tools.add(name.clone(), runtime);
            }
        }
        Ok(())
    }
}

fn described(descriptor: &NodeDescriptor, plugin: &LoadedManifest) -> NodeDescriptor {
    descriptor.clone().source(format!("plugin:{}", plugin.manifest.name))
}

fn info(entry: &Entry) -> PluginInfo {
    let plugin = &entry.plugin;
    let m = &plugin.manifest;
    PluginInfo {
        name: m.name.clone(),
        version: m.version.clone(),
        description: m.description.clone(),
        runtime: m.runtime.name().to_owned(),
        dir: plugin.dir.clone(),
        nodes: m.nodes.iter().map(|n| n.kind.clone()).collect(),
        tools: m.tools.iter().map(|t| t.name.clone()).collect(),
        permissions: m.permissions.clone(),
        trusted: entry.trusted,
        warnings: entry.warnings.clone(),
        #[cfg(feature = "environments")]
        environment: match &m.runtime {
            Runtime::Process(process) => process.environment.as_ref().map(crate::environment::Environment::label),
            _ => None,
        },
    }
}

/// Node kinds produced by a loader get the same namespace rules as manifest kinds:
/// `<name>.<kind>`, or (with `allow_unprefixed_kinds`) a plain name without `.`.
fn check_loader_kinds(manifest: &crate::manifest::PluginManifest, nodes: &[NodeEntry]) -> Result<(), PluginError> {
    let prefix = format!("{}.", manifest.name);
    let mut seen = std::collections::HashSet::new();
    for (descriptor, _) in nodes {
        let kind = descriptor.kind.as_str();
        let plain = manifest.allow_unprefixed_kinds && !kind.contains('.') && !kind.is_empty();
        if !kind.starts_with(&prefix) && !plain {
            return Err(PluginError::Manifest(format!(
                "plugin `{}`: node kind `{kind}` must start with `{prefix}`",
                manifest.name
            )));
        }
        if kind.chars().any(char::is_whitespace) || !seen.insert(kind) {
            return Err(PluginError::Manifest(format!(
                "plugin `{}`: invalid or duplicate node kind `{kind}`",
                manifest.name
            )));
        }
    }
    Ok(())
}

/// Transport for built-in runtimes; `None` for runtimes handled by a loader.
fn make_transport(plugin: &LoadedManifest) -> Result<Option<Arc<dyn Transport>>, PluginError> {
    let name = plugin.manifest.name.clone();
    match &plugin.manifest.runtime {
        #[cfg(feature = "process")]
        Runtime::Process(p) => Ok(Some(Arc::new(crate::process::ProcessTransport::new(plugin.clone(), p.clone())))),
        #[cfg(not(feature = "process"))]
        Runtime::Process(_) => Err(PluginError::RuntimeDisabled { plugin: name, runtime: "process".into() }),
        #[cfg(feature = "http")]
        Runtime::Http(h) => crate::http::HttpTransport::new(plugin, h.clone())
            .map(|t| Some(Arc::new(t) as Arc<dyn Transport>))
            .map_err(|e| PluginError::Runtime { plugin: name, message: e.to_string() }),
        #[cfg(not(feature = "http"))]
        Runtime::Http(_) => Err(PluginError::RuntimeDisabled { plugin: name, runtime: "http".into() }),
        _ => Ok(None),
    }
}

/// The tools a plugin listed in `initialize`, each keeping the effects its
/// manifest declared besides the ones it lists now: the manifest is what an
/// operator reviewed, so a running plugin can add effects but never drop one.
fn with_declared_effects(mut listed: Vec<ToolSpec>, declared: &[ToolSpec]) -> Vec<ToolSpec> {
    for tool in &mut listed {
        let Some(manifest) = declared.iter().find(|d| d.name == tool.name) else { continue };
        for effect in &manifest.effects {
            if !tool.effects.contains(effect) {
                tool.effects.push(*effect);
            }
        }
    }
    listed
}

#[cfg(test)]
mod tests {
    use graphrt_core::tool::{ToolEffect, ToolSpec};

    use super::with_declared_effects;

    #[test]
    fn a_plugin_lists_tools_at_startup_without_dropping_declared_effects() {
        let spec = |name: &str, effects: Vec<ToolEffect>| {
            ToolSpec::new(name, "d", serde_json::json!({})).with_effects(effects)
        };
        let declared = [spec("send_message", vec![ToolEffect::Send]), spec("find", vec![ToolEffect::Read])];
        let listed = vec![
            spec("send_message", Vec::new()),
            spec("find", vec![ToolEffect::Read, ToolEffect::Write]),
            spec("new_tool", vec![ToolEffect::Pay]),
        ];
        let tools = with_declared_effects(listed, &declared);
        let effects: Vec<&[ToolEffect]> = tools.iter().map(|t| t.effects.as_slice()).collect();
        assert_eq!(effects, [&[ToolEffect::Send][..], &[ToolEffect::Read, ToolEffect::Write], &[ToolEffect::Pay]]);
    }
}
