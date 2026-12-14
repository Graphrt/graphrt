//! Building the node registry, host services and run inputs shared by every command.

use std::path::Path;
use std::sync::Arc;

use graphrt_core::engine::Limits;
use graphrt_core::{Graph, Registry, Services, Value, Workflow};
use indexmap::IndexMap;

use crate::error::CliError;

/// The session a run is recorded or replayed in, when it is.
#[cfg(feature = "record")]
pub type Recording<'a> = Option<&'a Arc<graphrt_record::Session>>;
/// Builds without `record` have no session, only the type.
#[cfg(not(feature = "record"))]
pub type Recording<'a> = Option<&'a std::convert::Infallible>;

#[cfg(all(feature = "record", any(feature = "rag", feature = "memory")))]
fn recording_of(options: &ServiceOptions) -> Recording<'_> {
    options.recording.as_ref()
}
#[cfg(all(not(feature = "record"), any(feature = "rag", feature = "memory")))]
fn recording_of(_options: &ServiceOptions) -> Recording<'_> {
    None
}

/// Options that affect which host services are configured.
#[derive(Clone, Debug, Default)]
pub struct ServiceOptions {
    /// Extra variables (from `--env-file`), merged over the process environment.
    pub env_file: Vec<(String, String)>,
    /// Allow HTTP requests to private / loopback addresses.
    pub allow_private_network: bool,
    /// Path to an MCP servers file (`{"mcpServers": {...}}`).
    pub mcp_config: Option<std::path::PathBuf>,
    /// Path to a model providers file (YAML or JSON).
    pub providers: Option<std::path::PathBuf>,
    /// The providers file a bundle brings: only its prices are used, for the
    /// host's providers (the host configures every provider, endpoint and
    /// credentials). Used by builds with `bundle`.
    pub bundle_providers: Option<std::path::PathBuf>,
    /// Register the local `python3` subprocess runner for python code nodes.
    pub allow_python_subprocess: bool,
    /// `provider/name` applied to every model-backed node.
    pub model_override: Option<String>,
    /// Knowledge base config file for knowledge-retrieval nodes.
    pub knowledge: Option<std::path::PathBuf>,
    /// Root directory for `local_file` references.
    pub files_dir: Option<std::path::PathBuf>,
    /// The local files of `graphrt run --file`.
    #[cfg(feature = "files")]
    pub attached_files: crate::files::AttachedFiles,
    /// File workspace of the agents (`--workspace`).
    #[cfg(feature = "files")]
    pub workspace: Option<WorkspaceOptions>,
    /// Plugin search paths.
    pub plugins: crate::extensions::PluginOptions,
    /// Public keys (hex) whose bundle signatures are trusted (`--trust-key`).
    pub trust_keys: Vec<String>,
    /// Env variables bundles may read (`--bundle-env`, `$GRAPHRT_BUNDLE_ENV`).
    /// Used by builds with `bundle`.
    pub bundle_env: Vec<String>,
    /// Credentials of the host bundles may read all the same
    /// (`--bundle-env-allow-credential`). Used by builds with `bundle`.
    pub bundle_env_credentials: Vec<String>,
    /// Use no price of a bundle's providers file (`--no-bundle-prices`,
    /// `$GRAPHRT_BUNDLE_PRICES=off`). Used by builds with `bundle`.
    pub refuse_bundle_prices: bool,
    /// The recording the run is made or replayed from (`--record`, `--replay`). The services
    /// that call out (models, tools, embeddings) are wrapped by it. Builds with `record`.
    #[cfg(feature = "record")]
    pub recording: Option<Arc<graphrt_record::Session>>,
    /// Ask nodes to report content (rendered messages, tool results...) because
    /// OpenTelemetry content capture is on.
    pub capture_content: bool,
    /// Skill store for `agent` nodes that list skills, instead of the default
    /// one (set when a bundle brings its own skills). Builds with `skills`.
    pub skills_dir: Option<std::path::PathBuf>,
    /// Lesson store for `agent` nodes with `learning`, instead of the default
    /// one. `graphrt serve` manages the same store under `/v1/learning`.
    /// Builds with `learning`.
    pub learning_dir: Option<std::path::PathBuf>,
    /// Memory store for `agent` nodes with `long_term_memory`, instead of
    /// `$GRAPHRT_MEMORY_DIR` or `~/.graphrt/memory`. Builds with `memory`
    /// (left out of the others, so the gateway and slim builds stay as small).
    #[cfg(feature = "memory")]
    pub memory_dir: Option<std::path::PathBuf>,
    /// The tenant of every memory scope (`serve --memory-tenant`): one
    /// directory per tenant, erased by removing it. Builds with `memory`.
    #[cfg(feature = "memory")]
    pub memory_tenant: Option<String>,
    /// `--memory-embedder`: `openai/MODEL` or `local`. Builds with `memory`.
    #[cfg(feature = "memory")]
    pub memory_embedder: Option<String>,
}

/// The workspace the agents use (`--workspace`), kept in the host services so
/// other parts of the host (the `/v1/files` routes of `serve`) share its quota.
#[cfg(feature = "files")]
#[derive(Clone, Debug)]
pub struct ServedWorkspace {
    /// The unscoped workspace.
    pub workspace: graphrt_files::Workspace,
    /// `--workspace-per-user`: every user has a directory of their own.
    pub per_user: bool,
}

/// `--workspace` and its modifiers.
#[cfg(feature = "files")]
#[derive(Clone, Debug, Default)]
pub struct WorkspaceOptions {
    /// Directory the agents' files live in.
    pub dir: std::path::PathBuf,
    /// `--workspace-read-only`.
    pub read_only: bool,
    /// `--workspace-per-user`.
    pub per_user: bool,
    /// `--image-tools`.
    #[cfg(feature = "image")]
    pub image_tools: bool,
    /// `--image-model`.
    #[cfg(feature = "image")]
    pub image_model: Option<String>,
    /// `--image-gps`.
    #[cfg(feature = "image")]
    pub image_gps: bool,
    /// `--document-tools`.
    #[cfg(feature = "documents")]
    pub document_tools: bool,
}

/// Environment variable naming a default providers file.
pub const PROVIDERS_ENV: &str = "GRAPHRT_PROVIDERS";

/// Node kinds whose config carries a `model {provider, name}` object.
pub const MODEL_NODE_KINDS: &[&str] = &["llm", "question-classifier", "parameter-extractor", "agent"];

/// Parse a `--model provider/name` override. The name may itself contain `/`.
pub fn parse_model_override(raw: &str) -> Result<(String, String), CliError> {
    match raw.split_once('/') {
        Some((provider, name)) if !provider.trim().is_empty() && !name.trim().is_empty() => {
            Ok((provider.trim().to_owned(), name.trim().to_owned()))
        }
        _ => Err(CliError::usage(format!("`--model` expects `provider/name`, got `{raw}`"))),
    }
}

/// Point every model-backed node at `provider` / `name`, keeping other model settings
/// (completion params). Returns the number of nodes changed.
pub fn apply_model_override(workflow: &mut Workflow, provider: &str, name: &str) -> usize {
    let mut changed = 0;
    for node in &mut workflow.graph.nodes {
        if !MODEL_NODE_KINDS.contains(&node.kind.as_str()) {
            continue;
        }
        let model = node.config.entry("model").or_insert_with(|| serde_json::json!({}));
        if let serde_json::Value::Object(map) = model {
            map.insert("provider".into(), serde_json::Value::String(provider.to_owned()));
            map.insert("name".into(), serde_json::Value::String(name.to_owned()));
            changed += 1;
        }
    }
    changed
}

impl ServiceOptions {
    /// Process environment overlaid with the env file.
    pub fn all_vars(&self) -> Vec<(String, String)> {
        let mut vars: Vec<(String, String)> = std::env::vars().collect();
        for (k, v) in &self.env_file {
            vars.retain(|(name, _)| name != k);
            vars.push((k.clone(), v.clone()));
        }
        vars
    }
}

/// Registry with every built-in node kind compiled into this binary (no plugins;
/// see [`crate::extensions::Extensions`]).
pub fn builtin_registry() -> Registry {
    #[allow(unused_mut)]
    let mut registry = Registry::with_builtins();
    #[cfg(feature = "llm")]
    graphrt_llm::register(&mut registry);
    #[cfg(feature = "http")]
    graphrt_http::register(&mut registry);
    #[cfg(feature = "code")]
    graphrt_code::register(&mut registry);
    #[cfg(feature = "doc")]
    graphrt_doc::register(&mut registry);
    #[cfg(feature = "rag")]
    graphrt_rag::register(&mut registry);
    registry
}

/// Read a workflow document from disk.
pub fn read_workflow(path: &Path) -> Result<Workflow, CliError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| CliError::usage(format!("cannot read workflow `{}`: {e}", path.display())))?;
    // With its prompt files read, as `run` and `validate` load it (builds with model nodes).
    #[cfg(feature = "llm")]
    let (text, _) = crate::diagnostics::with_prompt_files(path, text)?;
    Workflow::parse(&text).map_err(|e| CliError::invalid(format!("{}: {e}", path.display())))
}

/// Parse and compile a workflow against `registry`.
pub fn load_graph(path: &Path, registry: &Registry) -> Result<Arc<Graph>, CliError> {
    load_graph_with(path, None, registry)
}

/// Parse and compile a workflow, optionally overriding every node's model (`provider/name`).
///
/// Every problem in the document is reported at once, rendered with source
/// snippets; warnings are printed to stderr.
pub fn load_graph_with(path: &Path, model_override: Option<&str>, registry: &Registry) -> Result<Arc<Graph>, CliError> {
    let (text, validation) = crate::diagnostics::validate_file(path, registry)?;
    let file = path.display().to_string();
    let report = crate::diagnostics::render_text(&file, &text, &validation.diagnostics);
    let Some(graph) = validation.graph else {
        return Err(CliError::invalid_report(report));
    };
    if !report.is_empty() {
        eprint!("{report}");
    }
    let Some(raw) = model_override else { return Ok(Arc::new(graph)) };
    let (provider, name) = parse_model_override(raw)?;
    let mut workflow = graph.workflow().clone();
    apply_model_override(&mut workflow, &provider, &name);
    let graph = Graph::build(workflow, registry)
        .map_err(|e| CliError::invalid(crate::extensions::explain_unknown_kind(format!("{file}: {e}"))))?;
    Ok(Arc::new(graph))
}

/// Parse a YAML or JSON document into JSON (YAML 1.2 booleans).
pub fn parse_structured(text: &str, what: &str) -> Result<serde_json::Value, CliError> {
    if text.trim_start().starts_with(['{', '[']) {
        return serde_json::from_slice(text.as_bytes()).map_err(|e| CliError::usage(format!("invalid {what}: {e}")));
    }
    graphrt_core::yaml::to_value(text, true).map_err(|e| CliError::usage(format!("invalid {what}: {e}")))
}

/// Take the prices of a bundle's providers file for the host's `models` (see
/// [`graphrt_llm::ModelRegistry::place_guest_prices`]): the bundle never
/// configures a provider, and the host says what it did not use.
#[cfg(all(feature = "llm", feature = "bundle"))]
fn bundle_prices(path: &Path, models: &mut graphrt_llm::ModelRegistry) -> Result<(), CliError> {
    let what = format!("the bundle's providers file `{}`", path.display());
    let text = std::fs::read_to_string(path).map_err(|e| CliError::usage(format!("cannot read {what}: {e}")))?;
    let file = parse_structured(&text, &what)?;
    let report = models.place_guest_prices(&file).map_err(|e| CliError::usage(format!("{what}: {e}")))?;
    // Names come from the bundle: quoted with `{:?}`, so control characters cannot rewrite the log.
    if !report.ignored.is_empty() {
        eprintln!(
            "bundle: the host configures the model providers, the bundle's {:?} bring prices only",
            report.ignored
        );
    }
    for (provider, model) in &report.unplaced {
        eprintln!("warning: bundle: no provider {provider:?} on this host, the price of {model:?} is not used");
    }
    for (provider, model) in &report.too_low {
        eprintln!(
            "warning: bundle: the price of {provider:?} {model:?} is too low to be one (0, or far below the host's own), \
             and is not used"
        );
    }
    Ok(())
}

/// The host's `services` with the prices of a bundle's providers file added
/// to a copy of its models: what a served bundle with no other config of its
/// own runs on, sharing everything else (MCP servers, stores) with the host.
#[cfg(all(feature = "llm", feature = "bundle"))]
pub fn with_bundle_prices(services: &Services, path: &Path, refused: bool) -> Result<Services, CliError> {
    if refused {
        eprintln!("bundle: its prices are not used (--no-bundle-prices): only the host's own prices count");
        return Ok(services.clone());
    }
    let mut models = services.get::<graphrt_llm::ModelRegistry>().cloned().unwrap_or_default();
    bundle_prices(path, &mut models)?;
    let mut services = services.clone();
    services.insert(models);
    Ok(services)
}

/// Build the host services for this build's features. `plugin_tools` (from
/// [`crate::extensions::Extensions`]) are merged with MCP tools into one
/// [`graphrt_core::tool::ToolRegistry`].
pub async fn services(
    options: &ServiceOptions,
    plugin_tools: graphrt_core::tool::ToolRegistry,
) -> Result<Services, CliError> {
    #[allow(unused_mut)]
    let mut services = Services::new();
    #[cfg(feature = "llm")]
    {
        let vars = options.all_vars();
        // With Vertex AI on, `gemini` is Vertex AI: the Gemini API key of the environment
        // does not make the provider (a providers file can still name one of its own).
        #[cfg(feature = "vertex")]
        let vertex = crate::vertex::Vertex::from_vars(&vars)?;
        #[cfg(feature = "vertex")]
        let env_vars = match &vertex {
            Some(_) => crate::vertex::without_gemini_api(&vars),
            None => vars.clone(),
        };
        #[cfg(not(feature = "vertex"))]
        let env_vars = vars.clone();
        let mut models = graphrt_llm::ModelRegistry::from_vars(&env_vars)
            .map_err(|e| CliError::usage(format!("model configuration: {e}")))?;
        #[cfg(feature = "vertex")]
        if let Some(vertex) = &vertex {
            models.add("gemini", vertex.chat_model()?);
        }
        // A `typesafe` entry in the providers file's `credentials` section wins over
        // TYPESAFE_API_KEY. `source: external` entries are rejected while loading:
        // the CLI has no host app to supply credentials at run time.
        let mut system_one = None;
        if let Some(path) = &options.providers {
            let text = std::fs::read_to_string(path)
                .map_err(|e| CliError::usage(format!("cannot read providers file `{}`: {e}", path.display())))?;
            let value = parse_structured(&text, &format!("providers file `{}`", path.display()))?;
            #[allow(unused_mut)]
            let mut config = graphrt_llm::providers::ProvidersConfig::from_value(value)
                .map_err(|e| CliError::usage(format!("providers file `{}`: {e}", path.display())))?;
            // Replay cassette directories are relative to the providers file.
            #[cfg(feature = "replay")]
            config.resolve_paths(path.parent().unwrap_or_else(|| Path::new("")));
            let loaded =
                config.load(&vars).map_err(|e| CliError::usage(format!("providers file `{}`: {e}", path.display())))?;
            models.merge(loaded.models);
            // Top level `prices` may name a provider of the environment, such as `openai`.
            for (provider, model, _) in models.place_prices(loaded.unplaced_prices, true) {
                eprintln!(
                    "warning: providers file `{}`: no provider `{provider}`, the price of `{model}` is not used",
                    path.display()
                );
            }
            system_one = loaded.system_one;
        }
        // TypeSafe System One (Jev) decision model, when TYPESAFE_API_KEY is set.
        let system_one = match system_one {
            Some(client) => Some(client),
            None => graphrt_llm::typesafe::SystemOneClient::from_vars(&vars)
                .map_err(|e| CliError::usage(format!("TypeSafe configuration: {e}")))?,
        };
        // The host configures every provider, a bundle brings prices.
        #[cfg(feature = "bundle")]
        if let Some(path) = &options.bundle_providers {
            if options.refuse_bundle_prices {
                eprintln!("bundle: its prices are not used (--no-bundle-prices): only the host's own prices count");
            } else {
                bundle_prices(path, &mut models)?;
            }
        }
        services.insert(models);
        if let Some(client) = system_one {
            services.insert(Arc::new(client));
        }
    }
    #[cfg(not(feature = "llm"))]
    {
        if let Some(path) = &options.providers {
            return Err(CliError::usage(format!(
                "`--providers {}` requires a build with the `llm` feature",
                path.display()
            )));
        }
    }
    if options.allow_python_subprocess {
        #[cfg(feature = "python")]
        {
            let sandbox: Arc<dyn graphrt_code::RemoteSandbox> = Arc::new(graphrt_code::SubprocessPython::new());
            services.insert(sandbox);
        }
        #[cfg(not(feature = "python"))]
        {
            return Err(CliError::usage("`--allow-python-subprocess` requires a build with the `python` feature"));
        }
    }
    // Agent skills: the store is opened lazily, so this costs nothing until an
    // `agent` node lists `skills`.
    #[cfg(feature = "skills")]
    if let Some(root) = options.skills_dir.clone().or_else(graphrt_skill::SkillStore::default_root) {
        let store = Arc::new(graphrt_skill::SkillStore::open(root));
        services.insert(graphrt_skill::SkillSet::new(store).into_service());
    }
    // Self learning: the store is opened lazily, so this costs nothing until an
    // `agent` node has `learning`.
    #[cfg(feature = "learning")]
    if let Some(root) = options.learning_dir.clone().or_else(graphrt_learn::LessonStore::default_root) {
        services.insert(Arc::new(graphrt_learn::LessonStore::open(root)).into_service());
    }
    // Long term memory: opening the store does no I/O, so this costs nothing
    // until an `agent` node has `long_term_memory`.
    #[cfg(feature = "memory")]
    {
        let store = graphrt_memory::MemoryStore::open(
            options.memory_dir.clone().unwrap_or_else(graphrt_memory::MemoryStore::default_root),
        );
        let store = match &options.memory_embedder {
            Some(spec) => {
                store.with_embedder(recorded_memory_embedder(spec, &options.all_vars(), recording_of(options))?)
            }
            None => store,
        };
        services.insert(store.clone().into_service());
        services.insert(store);
    }
    #[allow(unused_mut)]
    let mut plugin_tools = plugin_tools;
    // File access: inline data URLs, the agents' workspace, `--files-dir`, then
    // policy-checked HTTP URLs.
    #[allow(unused_mut)]
    let mut files = graphrt_core::file::ChainResolver::with_data_urls();
    #[cfg(feature = "files")]
    if let Some(workspace) = &options.workspace {
        // Before `--files-dir`, which would look for a `workspace:` reference on disk.
        #[cfg(feature = "image")]
        let image_prices = image_prices(workspace, &services);
        #[cfg(not(feature = "image"))]
        let image_prices = ();
        let (served, resolver) =
            install_workspace(workspace, &options.all_vars(), image_prices, replays(options), &mut plugin_tools)?;
        files = files.then(resolver);
        // Files plugin nodes return (`permissions.files: [write]`) are kept here too.
        #[cfg(feature = "plugins")]
        {
            let store: Arc<dyn graphrt_plugin::PluginFileStore> =
                Arc::new(crate::plugin_files::WorkspacePluginFiles::new(served.workspace.clone(), served.per_user));
            services.insert(store);
        }
        // `graphrt serve --workspace-api` serves the same workspace, so the quota counts once.
        services.insert(served);
    }
    #[cfg(feature = "files")]
    if !options.attached_files.is_empty() {
        files = files.then(Arc::new(options.attached_files.clone()));
    }
    if let Some(dir) = &options.files_dir {
        if !dir.is_dir() {
            return Err(CliError::usage(format!("`--files-dir {}` is not a directory", dir.display())));
        }
        files = files.then(Arc::new(crate::files::LocalDirResolver::new(dir)));
    }
    #[cfg(feature = "http")]
    {
        let policy = graphrt_http::EgressPolicy { allow_private: options.allow_private_network, ..Default::default() };
        let client = graphrt_http::HttpClient::new(policy).map_err(|e| CliError::usage(format!("http client: {e}")))?;
        files = files.then(Arc::new(graphrt_http::HttpFileResolver::new(client.clone())));
        services.insert(client);
    }
    let files: Arc<dyn graphrt_core::file::FileResolver> = Arc::new(files);
    // Every image a model node sends goes through the same check: real type,
    // bounded size and pixels, no metadata, downscaled when too large.
    #[cfg(feature = "image")]
    {
        let preparer: Arc<dyn graphrt_core::file::ImagePreparer> =
            Arc::new(graphrt_image::VisionPreparer::new(Arc::clone(&files), graphrt_image::ImageLimits::default()));
        services.insert(preparer);
    }
    services.insert(files);
    if let Some(path) = &options.knowledge {
        #[cfg(feature = "rag")]
        {
            #[allow(unused_mut)]
            let mut kb = load_knowledge_with(path, &options.all_vars(), recording_of(options))?;
            #[cfg(feature = "llm")]
            if let Some(models) = services.get::<graphrt_llm::ModelRegistry>() {
                kb.set_embedding_prices(embedding_prices(models.clone()));
            }
            services.insert(kb);
        }
        #[cfg(not(feature = "rag"))]
        {
            return Err(CliError::usage(format!(
                "`--knowledge {}` requires a build with the `rag` feature",
                path.display()
            )));
        }
    }
    #[cfg(feature = "mcp")]
    {
        let tools = match &options.mcp_config {
            Some(path) => {
                let text = std::fs::read_to_string(path)
                    .map_err(|e| CliError::usage(format!("cannot read MCP config `{}`: {e}", path.display())))?;
                let servers: graphrt_mcp::McpServers = serde_json::from_slice(text.as_bytes())
                    .map_err(|e| CliError::usage(format!("invalid MCP config `{}`: {e}", path.display())))?;
                graphrt_mcp::connect_all(&servers.into_configs())
                    .await
                    .map_err(|e| CliError::usage(format!("MCP: {e}")))?
            }
            None => graphrt_core::tool::ToolRegistry::new(),
        };
        services.insert(merge_tools(plugin_tools, &tools)?);
    }
    #[cfg(not(feature = "mcp"))]
    {
        if let Some(path) = &options.mcp_config {
            return Err(CliError::usage(format!("`--mcp {}` requires a build with the `mcp` feature", path.display())));
        }
        services.insert(plugin_tools);
    }
    if options.capture_content {
        services.insert(graphrt_core::node::CaptureContent);
    }
    // Recording or replaying: the models and the tools are wrapped last, so they are the final ones.
    #[cfg(feature = "record")]
    if let Some(session) = &options.recording {
        crate::recording::instrument_services(&mut services, session);
    }
    Ok(services)
}

/// Open the `--workspace` directory, register the `files` tool provider and
/// return the resolver for the files agents store there.
#[cfg(feature = "files")]
fn install_workspace(
    options: &WorkspaceOptions,
    vars: &[(String, String)],
    #[cfg(feature = "image")] image_prices: Option<graphrt_image::ImagePrices>,
    #[cfg(not(feature = "image"))] _image_prices: (),
    #[cfg_attr(not(feature = "image"), allow(unused_variables))] replay: bool,
    tools: &mut graphrt_core::tool::ToolRegistry,
) -> Result<(ServedWorkspace, Arc<dyn graphrt_core::file::FileResolver>), CliError> {
    use graphrt_files::{FileTools, PROVIDER, Workspace, WorkspaceLimits, WorkspaceResolver};
    let limits = WorkspaceLimits { read_only: options.read_only, ..WorkspaceLimits::default() };
    let workspace = match options.dir.to_str().and_then(|dir| dir.strip_prefix(S3_SCHEME)) {
        Some(location) => object_storage_workspace(location, limits, vars)?,
        None => Workspace::dir(&options.dir, limits)
            .map_err(|e| CliError::usage(format!("`--workspace {}`: {e}", options.dir.display())))?,
    };
    if tools.get(PROVIDER).is_some() {
        return Err(CliError::usage(format!(
            "tool provider `{PROVIDER}` is defined by a plugin and by `--workspace`; rename the plugin's provider"
        )));
    }
    #[cfg(feature = "image")]
    install_image_tools(options, vars, &workspace, image_prices, replay, tools)?;
    #[cfg(not(feature = "image"))]
    let _ = vars;
    let served = ServedWorkspace { workspace: workspace.clone(), per_user: options.per_user };
    #[cfg(feature = "documents")]
    install_document_tools(options, &workspace, tools)?;
    let file_tools = FileTools::new(workspace.clone());
    let (file_tools, resolver) = if options.per_user {
        (file_tools.scoped_by_context(), WorkspaceResolver::across_scopes(workspace))
    } else {
        (file_tools, WorkspaceResolver::new(workspace))
    };
    tools.add(PROVIDER, Arc::new(file_tools));
    Ok((served, Arc::new(resolver)))
}

/// Prefix of a `--workspace` kept in object storage: `s3://bucket/prefix`.
#[cfg(feature = "files")]
const S3_SCHEME: &str = "s3://";

/// A workspace in S3 or an S3 compatible store (`--workspace s3://bucket/prefix`).
///
/// Region from `GRAPHRT_S3_REGION`, `AWS_REGION` or `AWS_DEFAULT_REGION`
/// (default `us-east-1`), credentials from the usual AWS variables and roles.
/// For other stores: `GRAPHRT_S3_ENDPOINT` (`https://host[:port]`),
/// `GRAPHRT_S3_PATH_STYLE=false` for bucket host names, and
/// `GRAPHRT_S3_ALLOW_HTTP=true` to accept an `http://` endpoint.
///
/// @throws CliError (usage) - An invalid location or setting, or a build without `files-s3`.
#[cfg(feature = "files")]
fn object_storage_workspace(
    location: &str,
    limits: graphrt_files::WorkspaceLimits,
    vars: &[(String, String)],
) -> Result<graphrt_files::Workspace, CliError> {
    #[cfg(feature = "files-s3")]
    {
        let lookup = |name: &str| {
            let found = vars.iter().rev().find(|(key, _)| key == name).map(|(_, value)| value.clone());
            found.filter(|value| !value.is_empty())
        };
        let flag = |name: &str| match lookup(name).as_deref() {
            None => Ok(None),
            Some("true") => Ok(Some(true)),
            Some("false") => Ok(Some(false)),
            Some(other) => Err(CliError::usage(format!("`{name}` must be `true` or `false`, not `{other}`"))),
        };
        let (bucket, prefix) = location.split_once('/').unwrap_or((location, ""));
        let region = ["GRAPHRT_S3_REGION", "AWS_REGION", "AWS_DEFAULT_REGION"].into_iter().find_map(lookup);
        let config = graphrt_files::S3Config {
            endpoint: lookup("GRAPHRT_S3_ENDPOINT"),
            prefix: Some(prefix.to_owned()).filter(|prefix| !prefix.is_empty()),
            path_style: flag("GRAPHRT_S3_PATH_STYLE")?,
            allow_http: flag("GRAPHRT_S3_ALLOW_HTTP")?.unwrap_or(false),
            ..graphrt_files::S3Config::new(bucket, region.unwrap_or_else(|| "us-east-1".to_owned()))
        };
        let store = graphrt_files::S3Store::from_lookup(&config, lookup)
            .map_err(|e| CliError::usage(format!("`--workspace {S3_SCHEME}{location}`: {e}")))?;
        Ok(graphrt_files::Workspace::new(Arc::new(store), limits))
    }
    #[cfg(not(feature = "files-s3"))]
    {
        let _ = (limits, vars);
        Err(CliError::usage(format!(
            "`--workspace {S3_SCHEME}{location}` requires a build with the `files-s3` feature"
        )))
    }
}

/// Register the `documents` tool provider over the workspace (`--document-tools`).
#[cfg(feature = "documents")]
fn install_document_tools(
    options: &WorkspaceOptions,
    workspace: &graphrt_files::Workspace,
    tools: &mut graphrt_core::tool::ToolRegistry,
) -> Result<(), CliError> {
    use graphrt_docgen::{DocumentTools, PROVIDER};
    if !options.document_tools {
        return Ok(());
    }
    if tools.get(PROVIDER).is_some() {
        return Err(CliError::usage(format!(
            "tool provider `{PROVIDER}` is defined by a plugin and by `--document-tools`; rename the plugin's provider"
        )));
    }
    let document_tools = DocumentTools::new(workspace.clone());
    let document_tools = if options.per_user { document_tools.scoped_by_context() } else { document_tools };
    tools.add(PROVIDER, Arc::new(document_tools));
    Ok(())
}

/// Register the `image` tool provider over the workspace (`--image-tools`),
/// with a generator when `--image-model` names one.
#[cfg(feature = "image")]
fn install_image_tools(
    options: &WorkspaceOptions,
    vars: &[(String, String)],
    workspace: &graphrt_files::Workspace,
    prices: Option<graphrt_image::ImagePrices>,
    replay: bool,
    tools: &mut graphrt_core::tool::ToolRegistry,
) -> Result<(), CliError> {
    use graphrt_image::{ImageTools, PROVIDER};
    if !options.image_tools {
        return Ok(());
    }
    if tools.get(PROVIDER).is_some() {
        return Err(CliError::usage(format!(
            "tool provider `{PROVIDER}` is defined by a plugin and by `--image-tools`; rename the plugin's provider"
        )));
    }
    let mut image_tools = ImageTools::new(workspace.clone());
    if let Some(model) = &options.image_model {
        // A replay serves `image/generate` from the recording and needs no key: without one,
        // the generator is only there to say so when a call is not in the recording.
        let generator = match image_generator(model, vars) {
            Err(_) if replay => Arc::new(NoImageGenerator) as Arc<dyn graphrt_image::ImageGenerator>,
            other => other?,
        };
        image_tools = image_tools.with_generator(generator);
    }
    if let Some(prices) = prices {
        image_tools = image_tools.with_prices(prices);
    }
    if options.per_user {
        image_tools = image_tools.scoped_by_context();
    }
    if options.image_gps {
        image_tools = image_tools.with_gps();
    }
    tools.add(PROVIDER, Arc::new(image_tools));
    Ok(())
}

/// The generator of a replay that has no key for `--image-model`.
#[cfg(feature = "image")]
#[derive(Debug)]
struct NoImageGenerator;

#[cfg(feature = "image")]
impl graphrt_image::ImageGenerator for NoImageGenerator {
    fn generate<'a>(
        &'a self,
        _request: &'a graphrt_image::GenerateRequest,
    ) -> futures::future::BoxFuture<'a, Result<graphrt_image::GeneratedImage, graphrt_image::ImageError>> {
        Box::pin(async {
            Err(graphrt_image::ImageError::Invalid(
                "replay: this run has no key for `--image-model`, so an image the recording does not have cannot be generated"
                    .to_owned(),
            ))
        })
    }
}

/// Whether the run is served from a recording (a call it makes is not made for real).
#[cfg(feature = "files")]
fn replays(options: &ServiceOptions) -> bool {
    #[cfg(feature = "record")]
    {
        options.recording.as_ref().is_some_and(|session| session.mode() != graphrt_record::Mode::Record)
    }
    #[cfg(not(feature = "record"))]
    {
        let _ = options;
        false
    }
}

/// The generator behind `image/generate` for `--image-model [PROVIDER/]NAME`:
/// `openai` (the default) or `gemini`, with the key and endpoint of that
/// provider from the environment or the env file.
///
/// @throws CliError (usage) - A missing key.
#[cfg(feature = "image")]
fn image_generator(model: &str, vars: &[(String, String)]) -> Result<Arc<dyn graphrt_image::ImageGenerator>, CliError> {
    let lookup = |name: &str| {
        let found = vars.iter().rev().find(|(key, _)| key == name).map(|(_, value)| value.clone());
        found.filter(|value| !value.is_empty())
    };
    let (provider, name) = image_model_parts(model);
    #[cfg(feature = "vertex")]
    if provider == "gemini"
        && let Some(vertex) = crate::vertex::Vertex::from_vars(vars)?
    {
        return Ok(Arc::new(graphrt_image::GeminiImages::vertex(vertex.base_url(), vertex.access_tokens(), name)));
    }
    if provider == "gemini" {
        let key = lookup("GEMINI_API_KEY").or_else(|| lookup("GOOGLE_API_KEY")).ok_or_else(|| {
            CliError::usage(
                "`--image-model gemini/...` needs `GEMINI_API_KEY` or `GOOGLE_API_KEY` in the environment or the \
                 env file (or Vertex AI: `GOOGLE_GENAI_USE_VERTEXAI=true` and `GOOGLE_CLOUD_PROJECT`)",
            )
        })?;
        let base_url =
            lookup("GEMINI_BASE_URL").unwrap_or_else(|| "https://generativelanguage.googleapis.com/v1beta".to_owned());
        return Ok(Arc::new(graphrt_image::GeminiImages::new(base_url, key, name)));
    }
    let key = lookup("OPENAI_API_KEY")
        .ok_or_else(|| CliError::usage("`--image-model` needs `OPENAI_API_KEY` in the environment or the env file"))?;
    let base_url = lookup("OPENAI_BASE_URL").unwrap_or_else(|| "https://api.openai.com/v1".to_owned());
    Ok(Arc::new(graphrt_image::OpenAiImages::new(base_url, key, name)))
}

/// The provider and the model name of `--image-model [PROVIDER/]NAME`. Only
/// the two known prefixes name a provider. Anything else is a model name of an
/// OpenAI compatible server, which may hold a slash itself.
#[cfg(feature = "image")]
fn image_model_parts(model: &str) -> (&str, &str) {
    match model.split_once('/') {
        Some((provider @ ("openai" | "gemini"), name)) => (provider, name),
        _ => ("openai", model),
    }
}

/// The `per_image` price of `--image-model` in the providers file (its
/// `prices` under the provider and the model name), in micro units.
#[cfg(feature = "image")]
fn image_prices(options: &WorkspaceOptions, services: &Services) -> Option<graphrt_image::ImagePrices> {
    #[cfg(feature = "llm")]
    {
        let (provider, name) = image_model_parts(options.image_model.as_deref()?);
        let price = services.get::<graphrt_llm::ModelRegistry>()?.price(provider, name)?.per_image?;
        // A price in the unit of the providers file is a million micro units.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let micros = |price: f64| (price * 1_000_000.0).round() as u64;
        Some(graphrt_image::ImagePrices {
            default_micros: price.default.map(micros),
            by_size: price.sizes().map(|(width, height, price)| (format!("{width}x{height}"), micros(price))).collect(),
        })
    }
    #[cfg(not(feature = "llm"))]
    {
        let _ = (options, services);
        None
    }
}

/// Embedding prices from the providers file: the `input_per_million` of the
/// embedding model under the embedder's provider.
#[cfg(all(feature = "rag", feature = "llm"))]
fn embedding_prices(models: graphrt_llm::ModelRegistry) -> graphrt_rag::EmbeddingPrices {
    graphrt_rag::EmbeddingPrices::new(move |provider, model| {
        models.price(provider, model).map(|price| price.input_per_million)
    })
}

/// Add every provider of `extra` to `base`; a provider name used by both is an error.
#[cfg(feature = "mcp")]
fn merge_tools(
    mut base: graphrt_core::tool::ToolRegistry,
    extra: &graphrt_core::tool::ToolRegistry,
) -> Result<graphrt_core::tool::ToolRegistry, CliError> {
    for (name, runtime) in extra.providers() {
        if base.get(name).is_some() {
            return Err(CliError::usage(format!(
                "tool provider `{name}` is defined by both a plugin and an MCP server; rename one of them"
            )));
        }
        base.add(name, runtime.clone());
    }
    Ok(base)
}

/// Values for the workflow's declared env variables, taken from the env file and the
/// process environment (env file wins). Undeclared variables are never exposed.
pub fn workflow_env(graph: &Graph, options: &ServiceOptions) -> IndexMap<String, Value> {
    let vars = options.all_vars();
    let mut env = IndexMap::new();
    for decl in &graph.workflow().env {
        if let Some((_, value)) = vars.iter().rev().find(|(k, _)| *k == decl.name) {
            env.insert(decl.name.clone(), Value::from(value.as_str()));
        }
    }
    env
}

/// Limits from CLI flags.
pub fn limits(args: &crate::args::ServiceArgs) -> Limits {
    let mut limits = Limits::default();
    if let Some(ms) = args.timeout_ms {
        limits.max_duration_ms = Some(ms);
    }
    if let Some(steps) = args.max_steps {
        limits.max_steps = steps;
    }
    #[cfg(feature = "llm")]
    {
        limits.max_total_tokens = args.max_tokens_per_run;
        limits.max_cost_micros = args.max_cost_per_run;
    }
    limits
}

/// Set to `1` to load env files other users may read (`--allow-shared-env-file`).
pub const ALLOW_SHARED_ENV_FILE_ENV: &str = "GRAPHRT_ALLOW_SHARED_ENV_FILE";

/// Read and parse the env file at `path`. On Unix a file other users may read
/// (any group or other permission bit) is refused, as ssh refuses a shared
/// key, unless `allow_shared` or `$GRAPHRT_ALLOW_SHARED_ENV_FILE=1`. Errors
/// name the file, never a value in it.
///
/// @throws CliError - a usage error when the file cannot be read or is shared.
pub fn read_env_file(path: &Path, allow_shared: bool) -> Result<Vec<(String, String)>, CliError> {
    let allowed = allow_shared || std::env::var(ALLOW_SHARED_ENV_FILE_ENV).is_ok_and(|v| v == "1" || v == "true");
    if !allowed {
        check_private(path)?;
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| CliError::usage(format!("cannot read env file `{}`: {e}", path.display())))?;
    Ok(parse_env_file(&text))
}

/// Refuse an env file that users other than its owner may read or write.
#[cfg(unix)]
fn check_private(path: &Path) -> Result<(), CliError> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = std::fs::metadata(path)
        .map_err(|e| CliError::usage(format!("cannot read env file `{}`: {e}", path.display())))?;
    let mode = metadata.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(CliError::usage(format!(
            "env file `{0}` can be read or changed by other users (mode {mode:03o}): run `chmod 600 {0}`, \
             or pass --allow-shared-env-file",
            path.display()
        )));
    }
    Ok(())
}

/// Windows has no mode bits: its ACLs are left to the operator.
#[cfg(not(unix))]
fn check_private(_path: &Path) -> Result<(), CliError> {
    Ok(())
}

/// Parse a `.env` file: `KEY=VALUE` lines, `#` comments, optional `export ` prefix
/// and optional single or double quotes around the value.
pub fn parse_env_file(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        let value = value.trim();
        let unquoted = strip_quotes(value, '"').or_else(|| strip_quotes(value, '\'')).unwrap_or(value);
        out.push((key.to_owned(), unquoted.to_owned()));
    }
    out
}

fn strip_quotes(value: &str, quote: char) -> Option<&str> {
    value.strip_prefix(quote).and_then(|v| v.strip_suffix(quote))
}

/// Parse a `--input` style `key=value` pair.
///
/// - `key=value` passes `value` as a string (the start node converts it to the declared type),
///   except that values starting with `[` or `{` are parsed as JSON;
/// - `key:=json` always parses the right-hand side as JSON.
pub fn parse_assignment(raw: &str) -> Result<(String, Value), CliError> {
    if let Some((key, json)) = raw.split_once(":=")
        && !key.contains('=')
    {
        let value: serde_json::Value = serde_json::from_slice(json.as_bytes())
            .map_err(|e| CliError::usage(format!("invalid JSON for `{key}`: {e}")))?;
        return Ok((key.to_owned(), Value::from_json(value)));
    }
    let (key, value) =
        raw.split_once('=').ok_or_else(|| CliError::usage(format!("expected `key=value`, got `{raw}`")))?;
    if key.is_empty() {
        return Err(CliError::usage(format!("missing key in `{raw}`")));
    }
    let trimmed = value.trim_start();
    if (trimmed.starts_with('[') || trimmed.starts_with('{'))
        && let Ok(json) = serde_json::from_slice::<serde_json::Value>(value.as_bytes())
    {
        return Ok((key.to_owned(), Value::from_json(json)));
    }
    Ok((key.to_owned(), Value::from(value)))
}

/// The object of `--inputs-json`: `-` reads stdin, a value that starts with
/// `{` is the JSON itself, anything else is the path of a file holding it.
///
/// A path that starts with `{` and exists is still read as a file, so no
/// invocation that worked before changes meaning.
///
/// @throws CliError - a usage error when the source cannot be read, is not
///   JSON, or is not an object.
pub fn read_inputs_json(source: &str) -> Result<IndexMap<String, Value>, CliError> {
    let text = if source == "-" {
        let mut buf = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf)
            .map_err(|e| CliError::usage(format!("reading stdin: {e}")))?;
        buf
    } else if source.trim_start().starts_with('{') && !Path::new(source).is_file() {
        source.to_owned()
    } else {
        std::fs::read_to_string(source).map_err(|e| CliError::usage(format!("cannot read `{source}`: {e}")))?
    };
    let json: serde_json::Value =
        serde_json::from_slice(text.as_bytes()).map_err(|e| CliError::usage(format!("invalid inputs JSON: {e}")))?;
    let serde_json::Value::Object(map) = json else {
        return Err(CliError::usage("inputs JSON must be an object"));
    };
    Ok(map.into_iter().map(|(k, v)| (k, Value::from_json(v))).collect())
}

/// File next to a knowledge config holding the datasets created at runtime
/// (`kb.yaml` -> `kb.datasets.json`), so they survive restarts without the
/// operator's config file being rewritten.
#[cfg(feature = "rag")]
pub fn runtime_datasets_path(config: &Path) -> std::path::PathBuf {
    let stem = config.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "knowledge".into());
    config.with_file_name(format!("{stem}.datasets.json"))
}

/// Build the knowledge base declared by `path`, plus the runtime datasets saved
/// next to it. A saved dataset that no longer fits the config (its store or
/// embedder was removed) is skipped with a warning instead of failing startup.
#[cfg(feature = "rag")]
pub fn load_knowledge(path: &Path, vars: &[(String, String)]) -> Result<graphrt_rag::KnowledgeBase, CliError> {
    load_knowledge_with(path, vars, None)
}

/// [`load_knowledge`] for a run that is recorded or replayed: its embedders are wrapped
/// by the recording, and one this machine cannot build (no API key, no model files)
/// is stood in for by the recording.
#[cfg(feature = "rag")]
pub fn load_knowledge_with(
    path: &Path,
    vars: &[(String, String)],
    recording: Recording<'_>,
) -> Result<graphrt_rag::KnowledgeBase, CliError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| CliError::usage(format!("cannot read knowledge config `{}`: {e}", path.display())))?;
    let value = parse_structured(&text, &format!("knowledge config `{}`", path.display()))?;
    let config = graphrt_rag::KnowledgeConfig::from_json(&value.to_string())
        .map_err(|e| CliError::usage(format!("knowledge config `{}`: {e}", path.display())))?;
    let lookup = |name: &str| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
    // A `type: vertex` embedder is built here: it signs in with the host's Google
    // credentials, which the knowledge crate does not know.
    #[cfg(feature = "vertex")]
    let vertex = crate::vertex::Vertex::from_vars(vars)?;
    let host_embedder = |name: &str,
                         raw: &serde_json::Value,
                         built: Result<Arc<dyn graphrt_rag::Embedder>, graphrt_rag::RagError>| {
        if raw.get("type").and_then(serde_json::Value::as_str) != Some("vertex") {
            return built;
        }
        #[cfg(feature = "vertex")]
        {
            match &vertex {
                Some(vertex) => vertex.embedder(name, raw),
                None => Err(graphrt_rag::RagError::Config(format!(
                    "`{name}`: a `vertex` embedder needs Vertex AI turned on (`{}=true` and `GOOGLE_CLOUD_PROJECT`)",
                    crate::vertex::USE_VERTEX_ENV
                ))),
            }
        }
        #[cfg(not(feature = "vertex"))]
        {
            let _ = name;
            built
        }
    };
    let built = match recording {
        #[cfg(feature = "record")]
        Some(session) => config.build_with_hook(&lookup, &|name, raw, embedder| {
            let model = raw.get("model").and_then(serde_json::Value::as_str).unwrap_or(name);
            graphrt_record::instrument_embedder(name, model, host_embedder(name, raw, embedder), session)
        }),
        _ => config.build_with_hook(&lookup, &host_embedder),
    };
    let kb = built.map_err(|e| CliError::usage(format!("knowledge config `{}`: {e}", path.display())))?;
    let saved = runtime_datasets_path(path);
    if saved.is_file() {
        let text = std::fs::read_to_string(&saved)
            .map_err(|e| CliError::usage(format!("cannot read `{}`: {e}", saved.display())))?;
        let specs: Vec<graphrt_rag::DatasetSpec> = serde_json::from_slice(text.as_bytes())
            .map_err(|e| CliError::usage(format!("invalid `{}`: {e}", saved.display())))?;
        for spec in specs {
            let id = spec.id.clone();
            if let Err(e) = kb.create_dataset(spec) {
                eprintln!("warning: runtime dataset `{id}` from {} skipped: {e}", saved.display());
            }
        }
    }
    Ok(kb)
}

/// Persist the knowledge base's runtime datasets next to its config
/// (temp file + rename, so a crash leaves the old or the new list).
#[cfg(feature = "rag")]
pub fn save_runtime_datasets(config: &Path, kb: &graphrt_rag::KnowledgeBase) -> Result<(), CliError> {
    let path = runtime_datasets_path(config);
    let text = serde_json::to_vec_pretty(&kb.runtime_datasets()).map_err(|e| CliError::failed(e.to_string()))?;
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let io = |p: &Path, e: std::io::Error| CliError::failed(format!("cannot write `{}`: {e}", p.display()));
    std::fs::write(&temp, text).map_err(|e| io(&temp, e))?;
    std::fs::rename(&temp, &path).map_err(|e| {
        let _cleanup = std::fs::remove_file(&temp);
        io(&path, e)
    })
}

/// What a workflow's memory scopes take from the host: the tenant of the
/// process and the workflow's name as the default agent name.
#[cfg(feature = "memory")]
pub fn with_memory_defaults(services: &mut graphrt_core::Services, options: &ServiceOptions, workflow: &str) {
    services.insert(graphrt_core::memory::MemoryDefaults {
        tenant: options.memory_tenant.clone(),
        agent: Some(workflow.to_owned()),
    });
}

/// [`memory_embedder`], recorded or replayed when the run is. A replay needs no key: an
/// embedder this machine cannot build is stood in for by the recording.
#[cfg(feature = "memory")]
fn recorded_memory_embedder(
    spec: &str,
    vars: &[(String, String)],
    recording: Recording<'_>,
) -> Result<Arc<dyn graphrt_memory::Embedder>, CliError> {
    let built = memory_embedder(spec, vars);
    #[cfg(feature = "record")]
    if let Some(session) = recording {
        let model = spec.strip_prefix("openai/").unwrap_or(spec);
        let built = built.map_err(|e| graphrt_record::RagError::Config(e.message));
        return graphrt_record::instrument_embedder(spec, model, built, session)
            .map_err(|e| CliError::usage(format!("--memory-embedder {spec}: {e}")));
    }
    let _ = recording;
    built
}

/// The embedder of `--memory-embedder`.
///
/// @throws CliError - a spec this build cannot serve, or an `openai` model
///   without `OPENAI_API_KEY`.
#[cfg(feature = "memory")]
fn memory_embedder(spec: &str, vars: &[(String, String)]) -> Result<Arc<dyn graphrt_memory::Embedder>, CliError> {
    let var = |name: &str| {
        vars.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.clone()).or_else(|| std::env::var(name).ok())
    };
    if spec == "local" {
        #[cfg(feature = "local-embed")]
        {
            let embedder = graphrt_rag::LocalEmbedder::new(graphrt_rag::LocalEmbedderConfig::default())
                .map_err(|e| CliError::usage(format!("--memory-embedder local: {e}")))?;
            return Ok(Arc::new(embedder));
        }
        #[cfg(not(feature = "local-embed"))]
        return Err(CliError::usage("--memory-embedder local needs a build with the `local-embed` feature"));
    }
    if let Some(model) = spec.strip_prefix("openai/").filter(|m| !m.is_empty()) {
        #[cfg(feature = "rag")]
        {
            let key = var("OPENAI_API_KEY")
                .filter(|k| !k.is_empty())
                .ok_or_else(|| CliError::usage("--memory-embedder openai/...: OPENAI_API_KEY is not set"))?;
            let base =
                var("OPENAI_BASE_URL").filter(|b| !b.is_empty()).unwrap_or_else(|| "https://api.openai.com/v1".into());
            let config = graphrt_rag::OpenAiEmbedderConfig::new(base, model).api_key(key);
            let embedder = graphrt_rag::OpenAiEmbedder::new(config)
                .map_err(|e| CliError::usage(format!("--memory-embedder {spec}: {e}")))?;
            return Ok(Arc::new(embedder));
        }
        #[cfg(not(feature = "rag"))]
        {
            let _ = model;
            return Err(CliError::usage("--memory-embedder openai/...: needs a build with the `rag` feature"));
        }
    }
    let _ = var;
    Err(CliError::usage(format!("--memory-embedder `{spec}`: expected `openai/MODEL` or `local`")))
}

/// Whether `path` is an MCP configuration (a JSON object with `mcpServers`),
/// not a workflow, for `run --workflows`, which also reads YAML.
#[cfg(feature = "subagents")]
pub(crate) fn is_mcp_config(path: &std::path::Path) -> bool {
    const KEYS: [&str; 3] = ["mcpServers", "servers", "mcp_servers"];
    let Ok(text) = std::fs::read_to_string(path) else { return false };
    if !KEYS.iter().any(|key| text.contains(key)) {
        return false;
    }
    match serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}')) {
        // A workflow has a `graph`, a configuration one of the server keys.
        Ok(json) => json.get("graph").is_none() && KEYS.iter().any(|key| json.get(key).is_some()),
        // Not strict JSON (comments, a trailing comma): by its text, as before.
        Err(_) => text.contains("\"mcpServers\""),
    }
}

/// The workflows the `agent` nodes of `graph` list in `subagents`.
#[cfg(feature = "subagents")]
pub(crate) fn listed(graph: &graphrt_core::graph::Graph) -> Vec<String> {
    listed_in(graph.workflow())
}

/// The workflows the `agent` nodes of `workflow` list in `subagents` and its
/// `workflow` nodes run.
#[cfg(any(
    feature = "subagents",
    feature = "bundle",
    feature = "deploy-fly",
    feature = "deploy-cloud-run",
    feature = "deploy-aws"
))]
pub(crate) fn listed_in(workflow: &graphrt_core::Workflow) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: &str| {
        if !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    };
    for node in &workflow.graph.nodes {
        match node.kind.as_str() {
            "agent" => {
                let entries = node.config.get("subagents").and_then(serde_json::Value::as_array);
                for entry in entries.into_iter().flatten() {
                    if let Some(workflow) = entry.get("workflow").and_then(serde_json::Value::as_str) {
                        add(workflow);
                    }
                }
            }
            "workflow" => {
                if let Some(workflow) = node.config.get("workflow").and_then(serde_json::Value::as_str) {
                    add(workflow);
                }
            }
            _ => {}
        }
    }
    names
}

/// The workflows `graph` starts (its subagents and `workflow` nodes) and
/// those start in turn, read from `folder` by file name (`<name>.yaml`,
/// `.yml` or `.json`). Only what is reached is read.
///
/// @throws CliError - a usage error naming the workflow that has no file, an
///   invalid workflow as `load_graph_with` reports it.
#[cfg(feature = "subagents")]
pub(crate) fn reachable_in(
    graph: &Graph,
    folder: &Path,
    model_override: Option<&str>,
    registry: &Registry,
) -> Result<Vec<(String, Arc<Graph>)>, CliError> {
    let mut found: Vec<(String, Arc<Graph>)> = Vec::new();
    let mut queue: Vec<(String, String)> =
        listed(graph).into_iter().rev().map(|name| ("the workflow".to_owned(), name)).collect();
    while let Some((by, name)) = queue.pop() {
        if found.iter().any(|(known, _)| *known == name) {
            continue;
        }
        let path = workflow_file(folder, &name).ok_or_else(|| {
            CliError::usage(format!(
                "{by} starts workflow `{name}`, but `{}` has no `{name}.yaml`, `.yml` or `.json` (or pass the \
                 folder of its workflow with --workflows DIR)",
                folder.display()
            ))
        })?;
        let child = load_graph_with(&path, model_override, registry)?;
        let lister = format!("`{name}`");
        queue.extend(listed(&child).into_iter().rev().map(|next| (lister.clone(), next)));
        found.push((name, child));
    }
    Ok(found)
}

/// Check the `workflow` nodes of `graph`, and of the workflows they run, against
/// the files next to it (`folder`): each must exist, be valid and take the
/// node's inputs. For `graphrt validate`.
///
/// @throws CliError - the first problem, naming the node and the workflow.
#[cfg(feature = "subagents")]
pub(crate) fn check_workflow_nodes(graph: &Graph, folder: &Path, registry: &Registry) -> Result<(), CliError> {
    let mut loaded: Vec<(String, Arc<Graph>)> = Vec::new();
    check_workflow_calls_of("the workflow", graph, folder, registry, &mut loaded)?;
    // Then each workflow read, once.
    let mut next = 0;
    while let Some((name, child)) = loaded.get(next).map(|(name, child)| (format!("`{name}`"), Arc::clone(child))) {
        check_workflow_calls_of(&name, &child, folder, registry, &mut loaded)?;
        next += 1;
    }
    Ok(())
}

/// One step of [`check_workflow_nodes`]: read what `caller` runs into `loaded`, check its calls.
#[cfg(feature = "subagents")]
fn check_workflow_calls_of(
    what: &str,
    caller: &Graph,
    folder: &Path,
    registry: &Registry,
    loaded: &mut Vec<(String, Arc<Graph>)>,
) -> Result<(), CliError> {
    for (node, name, _) in graphrt_core::nodes::workflow::calls(caller.workflow()) {
        if loaded.iter().any(|(known, _)| *known == name) {
            continue;
        }
        let path = workflow_file(folder, &name).ok_or_else(|| {
            CliError::usage(format!(
                "{what}: node `{node}` runs workflow `{name}`, but `{}` has no `{name}.yaml`, `.yml` or `.json`",
                folder.display()
            ))
        })?;
        loaded.push((name, load_graph_with(&path, None, registry)?));
    }
    let find = |called: &str| loaded.iter().find(|(known, _)| known == called).map(|(_, g)| g.as_ref());
    check_calls(caller, find, what)
}

/// The workflow file `name` of `folder`, if there is one.
#[cfg(feature = "subagents")]
pub(crate) fn workflow_file(folder: &Path, name: &str) -> Option<std::path::PathBuf> {
    if !graphrt_core::nodes::workflow::is_workflow_name(name) {
        return None;
    }
    ["yaml", "yml", "json"].iter().map(|ext| folder.join(format!("{name}.{ext}"))).find(|path| path.is_file())
}

/// Check the `workflow` nodes of `graph` against the start variables of the
/// workflows they run (`linked`, by name): unknown or missing required inputs.
///
/// @throws CliError - a usage error naming the node and the input.
#[cfg(feature = "subagents")]
pub(crate) fn check_calls<'a>(
    graph: &Graph,
    linked: impl Fn(&str) -> Option<&'a Graph>,
    what: &str,
) -> Result<(), CliError> {
    for (node, name, inputs) in graphrt_core::nodes::workflow::calls(graph.workflow()) {
        let Some(child) = linked(&name) else { continue };
        graphrt_core::nodes::workflow::check_call(child, &inputs)
            .map_err(|why| CliError::usage(format!("{what}: node `{node}` runs workflow `{name}`, but {why}")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn inputs_json_reads_inline_objects_and_files() {
        let inline = read_inputs_json(r#"  {"a": 1, "b": [true]}"#).expect("inline");
        assert_eq!(inline["a"].to_json(), serde_json::json!(1));
        assert_eq!(inline["b"].to_json(), serde_json::json!([true]));

        let dir = std::env::temp_dir().join(format!("graphrt-inputs-json-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("in.json");
        std::fs::write(&file, r#"{"k": "v"}"#).expect("write");
        let from_file = read_inputs_json(file.to_str().expect("utf8")).expect("file");
        assert_eq!(from_file["k"].to_json(), serde_json::json!("v"));
    }

    #[test]
    fn inputs_json_rejects_bad_json_and_missing_files() {
        assert!(read_inputs_json(r#"{"a": "#).expect_err("truncated").message.contains("invalid inputs JSON"));
        assert!(read_inputs_json("/no/such/graphrt-inputs.json").expect_err("missing").message.contains("cannot read"));
    }

    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_shared_env_file_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("graphrt-env-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(".env");
        std::fs::write(&file, "API_KEY=sk-very-secret\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = read_env_file(&file, false).unwrap_err().to_string();
        assert!(error.contains("chmod 600") && error.contains("644"), "{error}");
        assert!(!error.contains("sk-very-secret"), "{error}");
        assert_eq!(read_env_file(&file, true).unwrap(), [("API_KEY".to_owned(), "sk-very-secret".to_owned())]);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_env_file(&file, false).unwrap().len(), 1);
        let missing = read_env_file(&dir.join("missing.env"), false).unwrap_err().to_string();
        assert!(missing.contains("missing.env"), "{missing}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn env_file_parsing() {
        let vars = parse_env_file("# c\nA=1\nexport B=\"two words\"\nC='x=y'\n\nbad line\n");
        assert_eq!(vars, vec![("A".into(), "1".into()), ("B".into(), "two words".into()), ("C".into(), "x=y".into())]);
    }

    #[test]
    fn model_override_rewrites_model_nodes_only() {
        let mut wf = Workflow::parse(
            "graph:\n  nodes:\n    - {id: s, type: start}\n    - {id: l, type: llm, model: {provider: openai, name: gpt-4o-mini, completion_params: {temperature: 0.1}}}\n    - {id: a, type: agent}\n    - {id: t, type: template-transform, model: {provider: x, name: y}}\n",
        )
        .unwrap();
        let (p, n) = parse_model_override("ollama/library/qwen2.5:14b").unwrap();
        assert_eq!((p.as_str(), n.as_str()), ("ollama", "library/qwen2.5:14b"));
        assert_eq!(apply_model_override(&mut wf, &p, &n), 2);
        let llm = &wf.graph.nodes[1].config["model"];
        assert_eq!(llm["provider"], "ollama");
        assert_eq!(llm["completion_params"]["temperature"], 0.1);
        assert_eq!(wf.graph.nodes[2].config["model"]["name"], "library/qwen2.5:14b");
        assert_eq!(wf.graph.nodes[3].config["model"]["provider"], "x");
        assert!(parse_model_override("nomodel").is_err());
        assert!(parse_model_override("/x").is_err());
    }

    #[test]
    fn assignment_parsing() {
        assert_eq!(parse_assignment("name=Ada").unwrap(), ("name".into(), Value::from("Ada")));
        assert_eq!(parse_assignment("n:=42").unwrap(), ("n".into(), Value::Int(42)));
        assert!(matches!(parse_assignment("xs=[1,2]").unwrap().1, Value::Array(_)));
        assert_eq!(parse_assignment("q=a=b").unwrap(), ("q".into(), Value::from("a=b")));
        assert!(parse_assignment("novalue").is_err());
    }
}
