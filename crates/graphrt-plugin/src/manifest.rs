//! Plugin manifests (`graphrt-plugin.json` / `graphrt-plugin.yaml`).

use std::path::{Path, PathBuf};

use graphrt_core::catalog::NodeDescriptor;
use graphrt_core::tool::ToolSpec;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::error::PluginError;
#[cfg(feature = "mcp-presets")]
use crate::mcp_preset::{McpServerSpec, PluginTemplate};

/// Protocol version spoken by this host.
pub const PROTOCOL_VERSION: u32 = 1;

/// Version of graphrt this host is, compared with a manifest's `min_graphrt_version`.
pub const GRAPHRT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Manifest file names, in lookup order.
pub const MANIFEST_FILES: &[&str] = &["graphrt-plugin.json", "graphrt-plugin.yaml", "graphrt-plugin.yml"];

/// Default per-request timeout.
pub const DEFAULT_TIMEOUT_MS: u64 = 60_000;
/// Default concurrent requests per plugin.
pub const DEFAULT_MAX_CONCURRENCY: usize = 16;
/// Default maximum protocol message size.
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
/// Largest protocol message size a manifest may ask for: the host buffers a whole
/// message in memory, so the cap must not be lifted without bound.
pub const MAX_MESSAGE_BYTES_CEILING: usize = 256 * 1024 * 1024;
/// Default for `limits.max_file_bytes`.
#[cfg(feature = "files")]
pub const DEFAULT_MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Largest accepted `limits.max_file_bytes`.
#[cfg(feature = "files")]
pub const MAX_FILE_BYTES_CEILING: u64 = 512 * 1024 * 1024;

/// A parsed and validated plugin manifest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawManifest")]
pub struct PluginManifest {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default = "default_protocol")]
    pub protocol_version: u32,
    /// Oldest graphrt release that loads the plugin (`MAJOR.MINOR.PATCH`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_graphrt_version: Option<String>,
    #[serde(flatten)]
    pub runtime: Runtime,
    #[serde(default)]
    pub permissions: Permissions,
    #[serde(default)]
    pub limits: Limits,
    /// `relative path -> sha256 hex`, verified before each process start.
    #[serde(default)]
    pub checksums: IndexMap<String, String>,
    #[serde(default)]
    pub nodes: Vec<NodeDescriptor>,
    #[serde(default)]
    pub tools: Vec<ToolSpec>,
    /// Allow node kinds that do not start with `<name>.`.
    #[serde(default)]
    pub allow_unprefixed_kinds: bool,
    /// Starter prompts a host may offer while the plugin is installed.
    #[cfg(feature = "mcp-presets")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub templates: Vec<PluginTemplate>,
    /// Events the plugin can start workflows on (see [`TriggerDescriptor`]).
    #[serde(default)]
    pub triggers: Vec<TriggerDescriptor>,
    /// Server side services a collaboration server may run for a workspace
    /// (see [`ServiceDescriptor`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<ServiceDescriptor>,
}

/// Events a collaboration server delivers to services, as written in `events`.
pub const SERVICE_EVENTS: &[&str] = &["project.changed", "version.saved", "member.joined"];

/// A server side service of a plugin, run by a collaboration server for the
/// workspaces that enable it (`graphrt collab`, see docs/collab.md).
///
/// It declares no new protocol: `tool` names one of the plugin's own tools,
/// which the server calls with `{"event": ..., "workspace": ..., ...}` for each
/// event it follows, and with `{"call": <input>, ...}` when a member calls the
/// service. The plugin runs sandboxed like any other (its process gets no host
/// environment beyond `permissions.env`), and only the workspace secrets an
/// owner grants reach it, as the tool call's secrets (trusted plugins only).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceDescriptor {
    /// `[a-z0-9_-]{1,64}`, unique in the manifest. Shown as `<plugin>/<id>`.
    pub id: String,
    /// Short label, e.g. "Send changes to a webhook".
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// The tool of this plugin that serves the service; declared in `tools`.
    pub tool: String,
    /// The lowest workspace role that may call it: `viewer`, `operator` or `owner`.
    /// Default `operator`. Events reach it whatever the role of who caused them.
    #[serde(default = "default_service_access")]
    pub access: String,
    /// Events it follows, from [`SERVICE_EVENTS`].
    #[serde(default)]
    pub events: Vec<String>,
    /// Workspace secrets it asks for; an owner grants each one when enabling it.
    #[serde(default)]
    pub secrets: Vec<String>,
    /// Whether it receives the project content with events and calls.
    #[serde(default)]
    pub reads_projects: bool,
}

fn default_service_access() -> String {
    "operator".into()
}

/// An event source a host can start workflows on, such as "a meeting was recorded".
///
/// The plugin declares no new protocol for it: `watch` names one of its own node
/// kinds, which the host calls outside any workflow run, over and over, with
/// `config` plus `cursor` (the `cursor` the previous call returned; absent on the
/// first call). The node long-polls and completes with the outputs `events` (a list
/// of objects, possibly empty) and `cursor` (a string to resume from), directly or
/// under a `data` output. Each event object starts one run of the workflows that chose
/// the trigger, as their inputs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerDescriptor {
    /// `[a-z0-9_-]{1,64}`, unique in the manifest. Hosts show it as `<plugin>.<id>`.
    pub id: String,
    /// Short label, e.g. "When a meeting is recorded".
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// The node kind the host calls to wait for events; declared in `nodes`.
    pub watch: String,
    /// Configuration passed to every `watch` call (an object).
    #[serde(default = "empty_object")]
    pub config: serde_json::Value,
    /// What each event carries, for hosts to show and for workflows' `start` inputs.
    #[serde(default)]
    pub outputs: Vec<graphrt_core::catalog::OutputDescriptor>,
}

fn empty_object() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

fn default_protocol() -> u32 {
    PROTOCOL_VERSION
}

/// Wire form of a manifest: every runtime field at the top level, unknown keys rejected
/// (so typos such as `comand` fail instead of being ignored).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    homepage: Option<String>,
    #[serde(default = "default_protocol")]
    protocol_version: u32,
    #[serde(default)]
    min_graphrt_version: Option<String>,
    runtime: String,
    // process
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: IndexMap<String, String>,
    #[serde(default)]
    inherit_env: bool,
    #[serde(default)]
    cwd: Option<String>,
    #[cfg(feature = "environments")]
    #[serde(default)]
    environment: Option<crate::environment::Environment>,
    // http
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    headers: IndexMap<String, String>,
    #[serde(default)]
    bearer_token_env: Option<String>,
    // wasm
    #[serde(default)]
    module: Option<String>,
    // mcp
    #[cfg(feature = "mcp-presets")]
    #[serde(default)]
    mcp: Option<McpServerSpec>,
    #[cfg(feature = "mcp-presets")]
    #[serde(default)]
    templates: Vec<PluginTemplate>,
    #[serde(default)]
    permissions: Permissions,
    #[serde(default)]
    limits: Limits,
    #[serde(default)]
    checksums: IndexMap<String, String>,
    #[serde(default)]
    nodes: Vec<NodeDescriptor>,
    #[serde(default)]
    tools: Vec<ToolSpec>,
    #[serde(default)]
    allow_unprefixed_kinds: bool,
    #[serde(default)]
    triggers: Vec<TriggerDescriptor>,
    #[serde(default)]
    services: Vec<ServiceDescriptor>,
}

impl TryFrom<RawManifest> for PluginManifest {
    type Error = String;

    fn try_from(raw: RawManifest) -> Result<Self, String> {
        let misplaced = |runtime: &str, fields: &[(&str, bool)]| -> Result<(), String> {
            match fields.iter().find(|(_, present)| *present) {
                Some((field, _)) => Err(format!("`{field}` is not valid for runtime `{runtime}`")),
                None => Ok(()),
            }
        };
        let process_fields = [
            ("command", raw.command.is_some()),
            ("args", !raw.args.is_empty()),
            ("env", !raw.env.is_empty()),
            ("inherit_env", raw.inherit_env),
            ("cwd", raw.cwd.is_some()),
            #[cfg(feature = "environments")]
            ("environment", raw.environment.is_some()),
        ];
        let http_fields = [
            ("url", raw.url.is_some()),
            ("headers", !raw.headers.is_empty()),
            ("bearer_token_env", raw.bearer_token_env.is_some()),
        ];
        let wasm_fields = [("module", raw.module.is_some())];
        #[cfg(feature = "mcp-presets")]
        let mcp_fields = [("mcp", raw.mcp.is_some())];
        #[cfg(not(feature = "mcp-presets"))]
        let mcp_fields: [(&str, bool); 0] = [];
        let runtime = match raw.runtime.as_str() {
            "process" => {
                misplaced("process", &http_fields)?;
                misplaced("process", &wasm_fields)?;
                misplaced("process", &mcp_fields)?;
                let command = raw.command.ok_or("runtime `process` requires `command`")?;
                #[cfg(feature = "environments")]
                if let Some(environment) = &raw.environment {
                    environment.validate(&command)?;
                }
                Runtime::Process(ProcessRuntime {
                    command,
                    args: raw.args,
                    env: raw.env,
                    inherit_env: raw.inherit_env,
                    cwd: raw.cwd,
                    #[cfg(feature = "environments")]
                    environment: raw.environment,
                    #[cfg(feature = "environments")]
                    prepared: None,
                    #[cfg(feature = "sandbox")]
                    sandbox: None,
                })
            }
            "http" => {
                misplaced("http", &process_fields)?;
                misplaced("http", &wasm_fields)?;
                misplaced("http", &mcp_fields)?;
                Runtime::Http(HttpRuntime {
                    url: raw.url.ok_or("runtime `http` requires `url`")?,
                    headers: raw.headers,
                    bearer_token_env: raw.bearer_token_env,
                })
            }
            "wasm" => {
                misplaced("wasm", &process_fields)?;
                misplaced("wasm", &http_fields)?;
                misplaced("wasm", &mcp_fields)?;
                Runtime::Wasm(WasmRuntime { module: raw.module.ok_or("runtime `wasm` requires `module`")? })
            }
            #[cfg(feature = "mcp-presets")]
            "mcp" => {
                misplaced("mcp", &process_fields)?;
                misplaced("mcp", &http_fields)?;
                misplaced("mcp", &wasm_fields)?;
                Runtime::Mcp(McpRuntime { mcp: raw.mcp.ok_or("runtime `mcp` requires `mcp` (the server)")? })
            }
            other => return Err(format!("unknown runtime `{other}` (expected process, http, wasm or mcp)")),
        };
        Ok(Self {
            name: raw.name,
            version: raw.version,
            description: raw.description,
            author: raw.author,
            license: raw.license,
            homepage: raw.homepage,
            protocol_version: raw.protocol_version,
            min_graphrt_version: raw.min_graphrt_version,
            runtime,
            permissions: raw.permissions,
            limits: raw.limits,
            checksums: raw.checksums,
            nodes: raw.nodes,
            tools: raw.tools,
            allow_unprefixed_kinds: raw.allow_unprefixed_kinds,
            #[cfg(feature = "mcp-presets")]
            templates: raw.templates,
            triggers: raw.triggers,
            services: raw.services,
        })
    }
}

/// How the plugin is executed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "runtime", rename_all = "lowercase")]
#[non_exhaustive]
pub enum Runtime {
    /// A child process speaking newline-delimited JSON-RPC over stdio.
    Process(ProcessRuntime),
    /// A remote service receiving JSON-RPC over HTTP POST.
    Http(HttpRuntime),
    /// A WebAssembly module, executed by a [`crate::PluginLoader`] registered for `wasm`.
    Wasm(WasmRuntime),
    /// No code: a remote MCP server the host registers as a tool provider
    /// (see [`crate::mcp_preset`]). The plugin host itself loads nothing for it.
    #[cfg(feature = "mcp-presets")]
    Mcp(McpRuntime),
}

impl Runtime {
    /// Runtime name as written in manifests.
    pub fn name(&self) -> &'static str {
        match self {
            Runtime::Process(_) => "process",
            Runtime::Http(_) => "http",
            Runtime::Wasm(_) => "wasm",
            #[cfg(feature = "mcp-presets")]
            Runtime::Mcp(_) => "mcp",
        }
    }
}

/// `runtime: process` settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProcessRuntime {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Fixed environment variables for the process.
    #[serde(default)]
    pub env: IndexMap<String, String>,
    /// Inherit the full host environment (off by default).
    #[serde(default)]
    pub inherit_env: bool,
    /// Working directory relative to the plugin directory.
    #[serde(default)]
    pub cwd: Option<String>,
    /// A runtime the host provisions before starting the process (see
    /// [`crate::environment`]).
    #[cfg(feature = "environments")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<crate::environment::Environment>,
    /// The interpreter an [`crate::EnvironmentProvider`] prepared for
    /// `environment`, run instead of `command`. Set by the host, never read from
    /// a manifest.
    #[cfg(feature = "environments")]
    #[serde(skip)]
    pub prepared: Option<PathBuf>,
    /// The sandbox the host starts the process through. Set by the host when it
    /// loads the plugin, never read from a manifest.
    #[cfg(feature = "sandbox")]
    #[serde(skip)]
    pub sandbox: Option<crate::sandbox::SandboxSetup>,
}

/// `runtime: http` settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HttpRuntime {
    pub url: String,
    #[serde(default)]
    pub headers: IndexMap<String, String>,
    /// Name of a host environment variable holding a bearer token.
    #[serde(default)]
    pub bearer_token_env: Option<String>,
}

/// `runtime: wasm` settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WasmRuntime {
    /// Module path relative to the plugin directory.
    pub module: String,
}

/// `runtime: mcp` settings.
#[cfg(feature = "mcp-presets")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpRuntime {
    /// The server the plugin declares.
    pub mcp: McpServerSpec,
}

/// What the plugin may access.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    /// Informational: the plugin makes network calls.
    #[serde(default)]
    pub network: bool,
    /// Host environment variables passed to the plugin process.
    #[serde(default)]
    pub env: Vec<String>,
    /// Send secret values in plaintext (otherwise masked).
    #[serde(default)]
    pub secrets: bool,
    /// File access of the plugin's nodes: `read` gets the bytes of the file
    /// values in a node's config, `write` may return files the host stores in
    /// the workspace (see `docs/plugins.md#files`).
    #[cfg(feature = "files")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileAccess>,
    /// With `secrets`' trust rules, plaintext only for secrets with these names
    /// (the last part of the selector, `user_jwt` for `{{#start.user_jwt#}}`, and
    /// the keys of a tool call `context`). Every other secret stays masked.
    #[cfg(feature = "sandbox")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_names: Vec<String>,
    /// Process plugins: the only hosts the plugin may connect to over TCP, as
    /// `host` (port 443), `host:port` or `*.suffix`. Enforced by a sandbox.
    #[cfg(feature = "sandbox")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domains: Vec<String>,
    /// Process plugins: folders the plugin may read and write. Enforced by a sandbox.
    #[cfg(feature = "sandbox")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fs: Option<FsPermissions>,
    /// Process plugins: whether the plugin may start other programs. Enforced by a sandbox.
    #[cfg(feature = "sandbox")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec: Option<ExecPermission>,
    /// Process plugins: may talk to the display server of the person's session (the X11 socket `$DISPLAY` names, or
    /// the Wayland socket of `$WAYLAND_DISPLAY`), so a headed browser can open its window. It matters in a manifest
    /// that declares a sandbox (`domains`, `fs` or `exec`) and does not make one declare it. Enforced by a sandbox.
    #[cfg(feature = "sandbox")]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub display: bool,
}

#[cfg(feature = "sandbox")]
/// `permissions.fs`: folders a sandboxed process plugin may use besides its own
/// directory (read) and a private scratch directory (write).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FsPermissions {
    /// Folders (or files) the plugin may read. Absolute, or relative to the plugin directory.
    #[serde(default)]
    pub read: Vec<String>,
    /// Folders the plugin may read and write. Absolute, or relative to the plugin directory.
    #[serde(default)]
    pub write: Vec<String>,
}

#[cfg(feature = "sandbox")]
/// `permissions.exec`: `true` any program, `false` none, or a list of program
/// names looked up on `PATH` (or absolute paths).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ExecPermission {
    /// Every program (`true`) or none besides the plugin's own command (`false`).
    Any(bool),
    /// These programs only.
    Programs(Vec<String>),
}

impl Permissions {
    /// Whether the manifest declares what a sandbox should enforce: `domains`,
    /// `fs` or `exec`. A manifest that only says `network: true` or lists
    /// `env` is a legacy one that declares nothing a sandbox can use.
    #[cfg(feature = "sandbox")]
    pub fn declares_sandbox(&self) -> bool {
        !self.domains.is_empty() || self.fs.is_some() || self.exec.is_some()
    }

    /// Whether the plugin may receive any secret in plaintext once trusted.
    pub fn wants_plaintext_secrets(&self) -> bool {
        #[cfg(feature = "sandbox")]
        {
            self.secrets || !self.secret_names.is_empty()
        }
        #[cfg(not(feature = "sandbox"))]
        {
            self.secrets
        }
    }
}

#[cfg(feature = "sandbox")]
/// Whether `host` (lowercase, no port) matches a `permissions.domains` entry
/// (`example.com`, `example.com:8443` or `*.example.com`) at `port`. An entry
/// without a port allows 443. `*.x` matches subdomains of `x`, not `x` itself.
pub fn domain_matches(entry: &str, host: &str, port: u16) -> bool {
    let (name, entry_port) = split_domain_entry(entry);
    if entry_port != port {
        return false;
    }
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    match name.strip_prefix("*.") {
        Some(suffix) => host.len() > suffix.len() + 1 && host.ends_with(&format!(".{suffix}")),
        None => host == name,
    }
}

#[cfg(feature = "sandbox")]
/// The lowercase name and port of a `permissions.domains` entry (443 when it
/// names none). IPv6 literals are not entries: a `:` that is not followed by a
/// port stays in the name, which validation then refuses.
fn split_domain_entry(entry: &str) -> (String, u16) {
    let entry = entry.trim().to_ascii_lowercase();
    match entry.rsplit_once(':') {
        Some((name, port)) => match port.parse() {
            Ok(port) => (name.to_owned(), port),
            Err(_) => (entry, 443),
        },
        None => (entry, 443),
    }
}

/// Domains whose subdomains anyone can get (hosting and storage services): a `*.` entry on one of them allows
/// the attacker's own tenant. A short list of the common ones, not the public suffix list.
#[cfg(feature = "sandbox")]
const SHARED_SUFFIXES: &[&str] = &[
    "amazonaws.com",
    "cloudfront.net",
    "github.io",
    "githubusercontent.com",
    "herokuapp.com",
    "azurewebsites.net",
    "blob.core.windows.net",
    "cloudapp.azure.com",
    "vercel.app",
    "netlify.app",
    "pages.dev",
    "workers.dev",
    "appspot.com",
    "blogspot.com",
    "web.app",
    "firebaseapp.com",
    "ngrok.io",
    "trycloudflare.com",
    "fly.dev",
    "onrender.com",
];

/// Registry suffixes with two labels: `*.co.uk` is every company, `*.acme.co.uk` is one.
#[cfg(feature = "sandbox")]
const REGISTRY_SUFFIXES: &[&str] = &["co.uk", "org.uk", "com.au", "co.jp", "co.id", "co.nz", "com.br"];

/// Checks `permissions.domains`, `fs`, `exec` and `secret_names`.
#[cfg(feature = "sandbox")]
fn validate_permissions(plugin: &str, permissions: &Permissions, runtime: &Runtime) -> Result<(), String> {
    for name in &permissions.secret_names {
        let valid = !name.is_empty()
            && name.len() <= 128
            && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
        if !valid {
            return Err(format!(
                "`permissions.secret_names` entry `{}` must be 1-128 characters of `A-Za-z0-9_.-`",
                name.escape_debug()
            ));
        }
    }
    if permissions.secrets && !permissions.secret_names.is_empty() {
        return Err(
            "`permissions.secrets: true` already allows every secret: drop `secret_names` or set `secrets: false`"
                .into(),
        );
    }
    for entry in &permissions.domains {
        let (name, _) = split_domain_entry(entry);
        let body = name.strip_prefix("*.").unwrap_or(&name);
        let valid_chars = body.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'));
        if body.is_empty() || body.starts_with('.') || body.ends_with("..") || body.contains("..") || !valid_chars {
            return Err(format!(
                "`permissions.domains` entry `{}` must be a host name (`example.com`, `example.com:8443` or `*.example.com`)",
                entry.escape_debug()
            ));
        }
    }
    for entry in &permissions.domains {
        let (name, _) = split_domain_entry(entry);
        if let Some(suffix) = name.strip_prefix("*.")
            && (!suffix.contains('.')
                || REGISTRY_SUFFIXES.contains(&suffix)
                || SHARED_SUFFIXES.iter().any(|shared| suffix == *shared || suffix.ends_with(&format!(".{shared}"))))
        {
            return Err(format!(
                "`permissions.domains` entry `{}` would allow every site under `{suffix}`, which other people can register or rent: name the hosts",
                entry.escape_debug()
            ));
        }
    }
    let sandboxed = permissions.declares_sandbox();
    if let Runtime::Process(process) = runtime
        && sandboxed
        && process.inherit_env
    {
        return Err("`inherit_env` hands the plugin every variable of the host, which a sandbox is there to prevent: list the ones it needs in `permissions.env`".into());
    }
    if permissions.display && !matches!(runtime, Runtime::Process(_)) {
        return Err("`permissions.display` applies to `runtime: process` only: WebAssembly plugins have no window, and HTTP and MCP plugins run elsewhere".into());
    }
    if sandboxed && !matches!(runtime, Runtime::Process(_)) {
        return Err("`permissions.domains`, `fs` and `exec` apply to `runtime: process` only: WebAssembly plugins have no access beyond `network`, and HTTP and MCP plugins run elsewhere".into());
    }
    if let Some(fs) = &permissions.fs {
        for path in fs.read.iter().chain(&fs.write) {
            if path.trim().is_empty() || path.contains('\0') || path.split(['/', '\\']).any(|segment| segment == "..") {
                return Err(format!("`permissions.fs` path `{}` must not be blank or use `..`", path.escape_debug()));
            }
            if let Some(variable) = fs_path_variable(path)? {
                check_folder_variable(plugin, permissions, path, variable, "`permissions.fs` path")?;
            }
        }
    }
    if let Some(ExecPermission::Programs(programs)) = &permissions.exec {
        for program in programs {
            if program.trim().is_empty() || program.contains('\0') {
                return Err(format!("`permissions.exec` entry `{}` must not be blank", program.escape_debug()));
            }
            check_exec_entry(plugin, permissions, program)?;
        }
    }
    Ok(())
}

/// The checks of a folder variable (`${GRAPHRT_PLUGIN_ACME__UPLOAD_DIR}`) in a `permissions.fs` path or a
/// `permissions.exec` entry (`what` names which): it is this plugin's own, and listed in `permissions.env`.
#[cfg(feature = "sandbox")]
fn check_folder_variable(
    plugin: &str,
    permissions: &Permissions,
    path: &str,
    variable: &str,
    what: &str,
) -> Result<(), String> {
    // The variable is this plugin's: `GRAPHRT_PLUGIN_ACME_FILES__UPLOAD_DIR` for `acme-files`.
    let Some(mapped) = fs_variable_prefix(plugin) else {
        return Err(format!(
            "{what} `{}` names a folder variable, which a plugin whose name has a `_` or two `-` in a \
             row cannot have: its name would not map to one prefix",
            path.escape_debug()
        ));
    };
    if fs_variable_owner(variable).as_deref() != Some(plugin) || !variable.starts_with(&mapped) {
        return Err(format!(
            "{what} `{}` names `${{{variable}}}`, which must start with `{mapped}`: a folder \
             variable belongs to the plugin that is named in it",
            path.escape_debug()
        ));
    }
    if !permissions.env.iter().any(|name| name == variable) {
        return Err(format!(
            "{what} `{}` names `${{{variable}}}`, which must be listed in `permissions.env` \
             (the plugin is told the folder it may use the same way)",
            path.escape_debug()
        ));
    }
    Ok(())
}

/// One entry of `permissions.exec`: a program name (looked up on `PATH`), an absolute path, a path inside the plugin
/// folder (`node_modules/x/browsers`), or a folder variable (`${NAME}`, `${NAME}/sub`) as `permissions.fs` has. A folder
/// entry, of the plugin or of a variable, may have a `*` in a segment (`${NAME}/chromium-*/chrome`), which graphrt
/// expands when it starts the plugin, in that one folder.
#[cfg(feature = "sandbox")]
fn check_exec_entry(plugin: &str, permissions: &Permissions, entry: &str) -> Result<(), String> {
    const WHAT: &str = "`permissions.exec` entry";
    let relabel = |error: String| error.replace("`permissions.fs` path", WHAT);
    let variable = fs_path_variable(entry).map_err(relabel)?;
    if let Some(variable) = variable {
        check_folder_variable(plugin, permissions, entry, variable, WHAT)?;
    }
    let inside_plugin = variable.is_none() && !entry.starts_with('/') && entry.contains('/');
    let in_folder = variable.is_some() || inside_plugin;
    if in_folder && entry.split(['/', '\\']).any(|segment| segment == "..") {
        return Err(format!("{WHAT} `{}` must not use `..`", entry.escape_debug()));
    }
    let pattern = entry.strip_prefix("${").and_then(|rest| rest.split_once('}')).map_or(entry, |(_, after)| after);
    if pattern.contains(['?', '[', ']', '{', '}']) && in_folder {
        return Err(format!("{WHAT} `{}` can use `*` and no other pattern character", entry.escape_debug()));
    }
    if pattern.contains('*') {
        if !in_folder {
            return Err(format!(
                "{WHAT} `{}` has a `*`, which is allowed only after a folder variable (`${{NAME}}/chromium-*`) or in a \
                 path inside the plugin folder",
                entry.escape_debug()
            ));
        }
        if pattern.contains("**") {
            return Err(format!(
                "{WHAT} `{}` has `**`: a `*` stands for part of one folder name",
                entry.escape_debug()
            ));
        }
    }
    Ok(())
}

/// The start of every variable that a `permissions.fs` path may name.
#[cfg(feature = "sandbox")]
pub const FS_VARIABLE_PREFIX: &str = "GRAPHRT_PLUGIN_";

/// The start of the folder variables of the plugin `plugin`: `GRAPHRT_PLUGIN_<NAME>__`, `NAME` being the plugin name in
/// capitals with each `-` as `_`. The `__` ends the name, and a name can hold no `__` (it has no `_` and no two `-` in a
/// row, or it gets no prefix), so the prefix names one plugin and `openai` never takes the folder of `openai-audio`.
/// `None` for a name that cannot be mapped that way.
#[cfg(feature = "sandbox")]
pub fn fs_variable_prefix(plugin: &str) -> Option<String> {
    let mappable = !plugin.is_empty()
        && !plugin.contains('_')
        && !plugin.contains("--")
        && !plugin.starts_with('-')
        && !plugin.ends_with('-')
        && plugin.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    mappable.then(|| format!("{FS_VARIABLE_PREFIX}{}__", plugin.to_ascii_uppercase().replace('-', "_")))
}

/// The plugin a folder variable belongs to, read back from its name (`GRAPHRT_PLUGIN_OPENAI_AUDIO__UPLOAD_DIR` is
/// `openai-audio`), or `None` when the name is not of the form `GRAPHRT_PLUGIN_<NAME>__<WHAT>_DIR`. The inverse of
/// [`fs_variable_prefix`]: a plugin owns a variable when this gives its name, and no two plugins own the same one.
#[cfg(feature = "sandbox")]
pub fn fs_variable_owner(variable: &str) -> Option<String> {
    let rest = variable.strip_prefix(FS_VARIABLE_PREFIX)?;
    let (name, what) = rest.split_once("__")?;
    let well_formed = !name.is_empty()
        && !name.starts_with('_')
        && !name.ends_with('_')
        && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && what.len() > "_DIR".len()
        && what.ends_with("_DIR");
    well_formed.then(|| name.to_ascii_lowercase().replace('_', "-"))
}

/// The variable a `permissions.fs` path starts with, `${NAME}` or `${NAME}/rest`: the folder is the value that
/// variable has in the environment of the host, for plugins whose folders are chosen by the person who runs them
/// (an upload folder). `None` for a plain path.
///
/// @throws String - The path starts with `${` but is not `${NAME}` followed by nothing or a `/`.
#[cfg(feature = "sandbox")]
pub fn fs_path_variable(path: &str) -> Result<Option<&str>, String> {
    let Some(rest) = path.strip_prefix("${") else { return Ok(None) };
    let (name, after) = rest
        .split_once('}')
        .ok_or_else(|| format!("`permissions.fs` path `{}` has no closing `}}`", path.escape_debug()))?;
    let valid_name = !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit());
    // Only a variable in the namespace graphrt controls: `GRAPHRT_PLUGIN_<PLUGIN>_..._DIR`. Any other name is a variable
    // that someone else defined and the manifest author chose (`HOME`, `NVM_DIR`, `AZURE_CONFIG_DIR`, `GH_CONFIG_DIR`),
    // and the person who runs the plugin never decided that it names a folder for this plugin. The variables graphrt
    // itself reads (`GRAPHRT_PLUGIN_PATH`, `GRAPHRT_PLUGIN_INDEX`, ...) do not end in `_DIR`.
    if valid_name && fs_variable_owner(name).is_none() {
        return Err(format!(
            "`permissions.fs` path `{}` names `${{{name}}}`, which is not a folder variable of graphrt: it must be \
             `{FS_VARIABLE_PREFIX}<PLUGIN>__<WHAT>_DIR` with a double `_` after the plugin name (for example \
             `{FS_VARIABLE_PREFIX}ACME__UPLOAD_DIR`), a name the person who runs the plugin sets on purpose",
            path.escape_debug()
        ));
    }
    if !valid_name || !(after.is_empty() || after.starts_with('/')) {
        return Err(format!(
            "`permissions.fs` path `{}` must be `${{NAME}}` or `${{NAME}}/sub`, with a variable name of letters, digits and `_`",
            path.escape_debug()
        ));
    }
    Ok(Some(name))
}

/// One entry of `permissions.files`.
#[cfg(feature = "files")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileAccess {
    /// File values in a node's config reach the plugin as a read only file
    /// (process plugins) or inline base64 (HTTP and WebAssembly plugins).
    Read,
    /// The plugin may return `{"$file_out": ...}` values, which the host
    /// stores in the workspace and turns into file values.
    Write,
}

#[cfg(feature = "files")]
impl Permissions {
    /// Whether `permissions.files` lists `access`.
    pub fn allows_files(&self, access: FileAccess) -> bool {
        self.files.contains(&access)
    }
}

/// Resource limits for plugin requests.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
    #[serde(default = "default_concurrency")]
    pub max_concurrency: usize,
    #[serde(default = "default_message_bytes")]
    pub max_message_bytes: usize,
    /// Largest file passed to or returned by a node of the plugin, in bytes.
    #[cfg(feature = "files")]
    #[serde(default = "default_file_bytes")]
    pub max_file_bytes: u64,
}

fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_MS
}
fn default_concurrency() -> usize {
    DEFAULT_MAX_CONCURRENCY
}
fn default_message_bytes() -> usize {
    DEFAULT_MAX_MESSAGE_BYTES
}
#[cfg(feature = "files")]
fn default_file_bytes() -> u64 {
    DEFAULT_MAX_FILE_BYTES
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout_ms: DEFAULT_TIMEOUT_MS,
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
            max_message_bytes: DEFAULT_MAX_MESSAGE_BYTES,
            #[cfg(feature = "files")]
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
        }
    }
}

impl PluginManifest {
    /// Parse a manifest from JSON text.
    pub fn from_json(text: &str) -> Result<Self, PluginError> {
        let manifest: Self = serde_json::from_str(text).map_err(|e| PluginError::Manifest(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Parse a manifest from YAML text.
    #[cfg(feature = "yaml")]
    pub fn from_yaml(text: &str) -> Result<Self, PluginError> {
        let raw = graphrt_core::yaml::to_value(text, true).map_err(|e| PluginError::Manifest(e.to_string()))?;
        let manifest: Self = serde_json::from_value(raw).map_err(|e| PluginError::Manifest(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Read a manifest file (JSON or YAML by extension).
    pub fn from_file(path: &Path) -> Result<Self, PluginError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| PluginError::Io { path: path.to_path_buf(), message: e.to_string() })?;
        let is_yaml = matches!(path.extension().and_then(|e| e.to_str()), Some("yaml" | "yml"));
        let parsed = if is_yaml { Self::parse_yaml(&text) } else { Self::from_json(&text) };
        parsed.map_err(|e| match e {
            PluginError::Manifest(m) => {
                PluginError::Manifest(format!("{}: {}", path.display(), with_newer_host_hint(m)))
            }
            other => other,
        })
    }

    #[cfg(feature = "yaml")]
    fn parse_yaml(text: &str) -> Result<Self, PluginError> {
        Self::from_yaml(text)
    }

    #[cfg(not(feature = "yaml"))]
    fn parse_yaml(_text: &str) -> Result<Self, PluginError> {
        Err(PluginError::Manifest("YAML manifests need the `yaml` feature".into()))
    }

    /// Check names, kinds and limits.
    pub fn validate(&self) -> Result<(), PluginError> {
        let bad = |m: String| Err(PluginError::Manifest(format!("plugin `{}`: {m}", self.name)));
        if !is_valid_name(&self.name) {
            return bad("name must be 1-64 characters of lowercase letters, digits, `-` or `_`".into());
        }
        if self.protocol_version != PROTOCOL_VERSION {
            return bad(format!(
                "protocol_version {} is not supported (this host speaks {PROTOCOL_VERSION})",
                self.protocol_version
            ));
        }
        if let Some(minimum) = &self.min_graphrt_version {
            check_min_graphrt_version(minimum, GRAPHRT_VERSION).or_else(bad)?;
        }
        if self.limits.max_concurrency == 0 {
            return bad("limits.max_concurrency must be at least 1".into());
        }
        if self.limits.timeout_ms == 0 {
            return bad("limits.timeout_ms must be positive".into());
        }
        if self.limits.max_message_bytes < 1024 {
            return bad("limits.max_message_bytes must be at least 1024".into());
        }
        if self.limits.max_message_bytes > MAX_MESSAGE_BYTES_CEILING {
            return bad(format!("limits.max_message_bytes must be at most {MAX_MESSAGE_BYTES_CEILING}"));
        }
        #[cfg(feature = "files")]
        if self.limits.max_file_bytes == 0 || self.limits.max_file_bytes > MAX_FILE_BYTES_CEILING {
            return bad(format!("limits.max_file_bytes must be between 1 and {MAX_FILE_BYTES_CEILING}"));
        }
        // Kinds and tool names are printed by `plugin install`, `list` and `info`:
        // a control character in one could drive the operator's terminal, so it
        // is refused (and shown escaped in the error).
        let prefix = format!("{}.", self.name);
        let mut seen = std::collections::HashSet::new();
        for node in &self.nodes {
            if node.kind.trim().is_empty() || node.kind.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return bad(format!("invalid node kind `{}`", node.kind.escape_debug()));
            }
            if !node.kind.starts_with(&prefix) {
                if !self.allow_unprefixed_kinds {
                    return bad(format!("node kind `{}` must start with `{prefix}`", node.kind));
                }
                // Unprefixed kinds are plain names: they may never claim another
                // plugin's `<name>.` namespace.
                if node.kind.contains('.') {
                    return bad(format!(
                        "node kind `{}` uses another namespace; unprefixed kinds must not contain `.`",
                        node.kind
                    ));
                }
            }
            if node.container {
                return bad(format!("node kind `{}`: container nodes are not supported by plugins", node.kind));
            }
            if !seen.insert(node.kind.as_str()) {
                return bad(format!("duplicate node kind `{}`", node.kind));
            }
        }
        let mut tool_names = std::collections::HashSet::new();
        for tool in &self.tools {
            let has_control = tool.name.chars().any(char::is_control);
            if tool.name.trim().is_empty() || has_control || !tool_names.insert(tool.name.as_str()) {
                return bad(format!("invalid or duplicate tool name `{}`", tool.name.escape_debug()));
            }
            let mut effects = std::collections::HashSet::new();
            if let Some(twice) = tool.effects.iter().find(|effect| !effects.insert(**effect)) {
                return bad(format!("tool `{}`: effect `{}` is listed twice", tool.name, twice.as_str()));
            }
        }
        let mut trigger_ids = std::collections::HashSet::new();
        for trigger in &self.triggers {
            if !is_valid_name(&trigger.id) {
                return bad(format!(
                    "trigger id `{}` must be 1-64 characters of lowercase letters, digits, `-` or `_`",
                    trigger.id.escape_debug()
                ));
            }
            if !trigger_ids.insert(trigger.id.as_str()) {
                return bad(format!("duplicate trigger id `{}`", trigger.id));
            }
            if trigger.title.trim().is_empty() || trigger.title.chars().any(char::is_control) {
                return bad(format!(
                    "trigger `{}`: `title` must be non-blank text without control characters",
                    trigger.id
                ));
            }
            if !self.nodes.iter().any(|node| node.kind == trigger.watch) {
                return bad(format!(
                    "trigger `{}`: `watch` `{}` must be one of the plugin's node kinds",
                    trigger.id,
                    trigger.watch.escape_debug()
                ));
            }
            if !trigger.config.is_object() {
                return bad(format!("trigger `{}`: `config` must be an object", trigger.id));
            }
        }
        match &self.runtime {
            Runtime::Process(p) if p.command.trim().is_empty() => bad("`command` must not be empty".into()),
            Runtime::Process(p) => validate_process_paths(p).or_else(bad),
            Runtime::Http(h) if !(h.url.starts_with("http://") || h.url.starts_with("https://")) => {
                bad(format!("`url` must be an http(s) URL, got `{}`", h.url))
            }
            Runtime::Http(h) => self.validate_http(h),
            Runtime::Wasm(w) if w.module.trim().is_empty() => bad("`module` must not be empty".into()),
            Runtime::Wasm(w) if !is_inside(&w.module) => {
                bad(format!("`module` `{}` must be relative and inside the plugin directory", w.module))
            }
            #[cfg(feature = "mcp-presets")]
            Runtime::Mcp(_) if !self.nodes.is_empty() || !self.tools.is_empty() => {
                bad("runtime `mcp` takes its tools from the server: `nodes` and `tools` must be empty".into())
            }
            #[cfg(feature = "mcp-presets")]
            Runtime::Mcp(m) => m.mcp.validate(&self.permissions.env).or_else(bad),
            _ => Ok(()),
        }?;
        #[cfg(feature = "mcp-presets")]
        let _templates_checked: () = crate::mcp_preset::validate_templates(&self.templates).or_else(bad)?;
        self.validate_services().or_else(bad)?;
        #[cfg(feature = "sandbox")]
        validate_permissions(&self.name, &self.permissions, &self.runtime).or_else(bad)?;
        for path in self.checksums.keys() {
            if !is_inside(path) {
                return bad(format!("checksum path `{path}` must be relative and inside the plugin directory"));
            }
        }
        // When checksums are used, the code that actually runs must be pinned too.
        if !self.checksums.is_empty() {
            let entrypoint = match &self.runtime {
                Runtime::Process(p) if Path::new(&p.command).components().count() > 1 && is_inside(&p.command) => {
                    Some(p.command.trim_start_matches("./"))
                }
                Runtime::Wasm(w) => Some(w.module.trim_start_matches("./")),
                _ => None,
            };
            if let Some(entry) = entrypoint {
                let pinned = self.checksums.keys().any(|k| k.trim_start_matches("./") == entry);
                if !pinned {
                    return bad(format!("`checksums` must include the entrypoint `{entry}`"));
                }
            }
        }
        Ok(())
    }

    fn validate_services(&self) -> Result<(), String> {
        let mut ids = std::collections::HashSet::new();
        for service in &self.services {
            if !is_valid_name(&service.id) {
                return Err(format!(
                    "service id `{}` must be 1-64 characters of lowercase letters, digits, `-` or `_`",
                    service.id.escape_debug()
                ));
            }
            if !ids.insert(service.id.as_str()) {
                return Err(format!("duplicate service id `{}`", service.id));
            }
            if service.title.trim().is_empty() || service.title.chars().any(char::is_control) {
                return Err(format!(
                    "service `{}`: `title` must be non-blank text without control characters",
                    service.id
                ));
            }
            if !self.tools.iter().any(|tool| tool.name == service.tool) {
                return Err(format!(
                    "service `{}`: `tool` `{}` must be one of the plugin's tools",
                    service.id,
                    service.tool.escape_debug()
                ));
            }
            if !matches!(service.access.as_str(), "viewer" | "operator" | "owner") {
                return Err(format!("service `{}`: `access` must be viewer, operator or owner", service.id));
            }
            if let Some(event) = service.events.iter().find(|e| !SERVICE_EVENTS.contains(&e.as_str())) {
                return Err(format!(
                    "service `{}`: unknown event `{}` (expected one of {})",
                    service.id,
                    event.escape_debug(),
                    SERVICE_EVENTS.join(", ")
                ));
            }
            let env_name = |n: &str| {
                !n.is_empty()
                    && n.len() <= 128
                    && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    && !n.starts_with(|c: char| c.is_ascii_digit())
            };
            if let Some(name) = service.secrets.iter().find(|n| !env_name(n)) {
                return Err(format!(
                    "service `{}`: secret `{}` is not a variable name",
                    service.id,
                    name.escape_debug()
                ));
            }
            if !service.secrets.is_empty() && !self.permissions.wants_plaintext_secrets() {
                return Err(format!("service `{}` asks for secrets: set `permissions.secrets: true`", service.id));
            }
        }
        Ok(())
    }

    /// HTTP plugins receive data over the network, so credentials and secrets
    /// travel only over TLS (loopback excepted) and the bearer-token variable must
    /// be declared in `permissions.env` (shown to operators at install time).
    fn validate_http(&self, h: &HttpRuntime) -> Result<(), PluginError> {
        let bad = |m: String| Err(PluginError::Manifest(format!("plugin `{}`: {m}", self.name)));
        let sensitive = h.bearer_token_env.is_some() || self.permissions.secrets;
        if sensitive && !h.url.starts_with("https://") && !is_loopback_url(&h.url) {
            return bad(format!(
                "`url` `{}` must use https:// when `bearer_token_env` or `permissions.secrets` is set",
                h.url
            ));
        }
        if let Some(var) = &h.bearer_token_env
            && !self.permissions.env.iter().any(|e| e == var)
        {
            return bad(format!("`bearer_token_env` `{var}` must also be listed in `permissions.env`"));
        }
        Ok(())
    }
}

/// A process plugin's `cwd` stays inside the plugin directory, and a relative
/// `command` cannot climb out of it with `..`. Bare names (`python3`, looked
/// up in `PATH`) and absolute system paths (`/usr/bin/node`) stay allowed: the
/// operator chose to install a plugin that runs them.
///
/// @throws String - The reason, for the manifest error.
fn validate_process_paths(process: &ProcessRuntime) -> Result<(), String> {
    if let Some(cwd) = &process.cwd
        && !is_inside(cwd)
    {
        return Err(format!("`cwd` `{cwd}` must be relative and inside the plugin directory"));
    }
    let command = Path::new(&process.command);
    let is_rooted = process.command.starts_with(['/', '\\'])
        || command.has_root()
        || command.components().any(|part| matches!(part, std::path::Component::Prefix(_)));
    if !is_rooted && process.command.split(['/', '\\']).any(|segment| segment == "..") {
        return Err(format!("`command` `{}` must not leave the plugin directory with `..`", process.command));
    }
    Ok(())
}

/// Relative path without `..` segments. A leading `/` or `\` and a drive prefix
/// (`C:`) are rejected on every platform: on Windows `/etc/x` is not "absolute"
/// (no drive) but still escapes the plugin directory when joined.
pub(crate) fn is_inside(path: &str) -> bool {
    let candidate = Path::new(path);
    !path.trim().is_empty()
        && !path.starts_with(['/', '\\'])
        && !candidate.has_root()
        && !candidate.components().any(|part| matches!(part, std::path::Component::Prefix(_)))
        && !path.split(['/', '\\']).any(|seg| seg == "..")
}

/// Whether an http(s) URL points at the local machine.
pub(crate) fn is_loopback_url(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if let Some(stripped) = host.strip_prefix('[') {
        stripped.split(']').next().unwrap_or_default()
    } else {
        host.split(':').next().unwrap_or_default()
    };
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// `MAJOR.MINOR.PATCH` as numbers, or `None` when `text` is not of that form.
fn release_numbers(text: &str) -> Option<[u64; 3]> {
    let mut parts = text.split('.');
    let mut numbers = [0; 3];
    for number in &mut numbers {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *number = part.parse().ok()?;
    }
    parts.next().is_none().then_some(numbers)
}

/// Refuses a plugin whose `min_graphrt_version` is newer than `host`.
///
/// A host with a pre-release (`1.1.0-rc.1`) is older than the release of the
/// same numbers, so it loads plugins that need `1.0.x` but not `1.1.0`.
fn check_min_graphrt_version(minimum: &str, host: &str) -> Result<(), String> {
    let needed = release_numbers(minimum.trim()).ok_or_else(|| {
        format!("min_graphrt_version `{}` is not a version (MAJOR.MINOR.PATCH, e.g. 1.0.0)", minimum.escape_debug())
    })?;
    let (core, pre_release) = match host.split_once('-') {
        Some((core, _)) => (core, true),
        None => (host, false),
    };
    let Some(have) = release_numbers(core) else {
        return Err(format!("cannot read this host's version `{host}`"));
    };
    if have > needed || (have == needed && !pre_release) {
        return Ok(());
    }
    Err(format!("needs graphrt {} or newer, this is graphrt {host}: upgrade graphrt to use it", minimum.trim()))
}

/// Valid plugin names: `[a-z0-9_-]{1,64}`.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// A manifest together with the directory it was loaded from.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedManifest {
    pub manifest: PluginManifest,
    /// Plugin directory (relative paths in the manifest resolve against it).
    pub dir: PathBuf,
}

impl LoadedManifest {
    /// Find and load the manifest inside `dir`.
    pub fn from_dir(dir: &Path) -> Result<Self, PluginError> {
        let path = manifest_in(dir)
            .ok_or_else(|| PluginError::Manifest(format!("no plugin manifest found in {}", dir.display())))?;
        Self::from_path(&path)
    }

    /// Load a manifest file; the plugin directory is its parent.
    pub fn from_path(path: &Path) -> Result<Self, PluginError> {
        let manifest = PluginManifest::from_file(path)?;
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        Ok(Self { manifest, dir })
    }

    /// Resolve a manifest-relative path.
    pub fn resolve(&self, relative: &str) -> PathBuf {
        self.dir.join(relative)
    }
}

/// The manifest file inside `dir`, if any.
pub fn manifest_in(dir: &Path) -> Option<PathBuf> {
    MANIFEST_FILES.iter().map(|f| dir.join(f)).find(|p| p.is_file())
}

/// A manifest file refused for a key, runtime or value this version does not know was
/// most likely written for a newer graphrt. The parser only names the key ("unknown field
/// `triggers`, expected one of ..."), which reads as a broken plugin, so say what to do
/// first and keep the parser's words after it.
fn with_newer_host_hint(message: String) -> String {
    const MARKERS: [&str; 3] = ["unknown field `", "unknown runtime `", "unknown variant `"];
    let unknown = MARKERS.iter().find_map(|marker| {
        let rest = &message[message.find(marker)? + marker.len()..];
        Some(&rest[..rest.find('`')?])
    });
    match unknown {
        Some(name) => format!(
            "this plugin uses `{name}`, which this version of graphrt does not know. It was probably made \
             for a newer graphrt: update graphrt and try again (or check the spelling if this is your own \
             plugin). Details: {message}"
        ),
        None => message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> serde_json::Value {
        serde_json::json!({
            "name": "acme",
            "runtime": "process",
            "command": "python3",
            "args": ["plugin.py"],
            "nodes": [{"kind": "acme.x", "title": "X"}]
        })
    }

    #[test]
    fn parses_process_manifest() {
        let m = PluginManifest::from_json(&base().to_string()).unwrap();
        assert_eq!(m.runtime.name(), "process");
        assert_eq!(m.limits.max_concurrency, DEFAULT_MAX_CONCURRENCY);
        assert_eq!(m.nodes[0].kind, "acme.x");
    }

    fn with_service(service: serde_json::Value, secrets: bool) -> Result<PluginManifest, PluginError> {
        let mut v = base();
        v["tools"] = serde_json::json!([{"name": "hook", "description": "d", "parameters": {"type": "object"}}]);
        v["permissions"] = serde_json::json!({"secrets": secrets});
        v["services"] = serde_json::json!([service]);
        PluginManifest::from_json(&v.to_string())
    }

    #[test]
    fn parses_and_checks_services() {
        let m = with_service(
            serde_json::json!({"id": "webhook", "title": "Webhook", "tool": "hook", "events": ["project.changed"], "secrets": ["WEBHOOK_URL"]}),
            true,
        )
        .unwrap();
        assert_eq!(m.services[0].access, "operator");
        assert!(!m.services[0].reads_projects);
        // The tool must exist, events must be known, secrets need the permission.
        assert!(with_service(serde_json::json!({"id": "w", "title": "W", "tool": "nope"}), false).is_err());
        assert!(
            with_service(serde_json::json!({"id": "w", "title": "W", "tool": "hook", "events": ["x"]}), false).is_err()
        );
        assert!(
            with_service(serde_json::json!({"id": "w", "title": "W", "tool": "hook", "secrets": ["K"]}), false)
                .is_err()
        );
        assert!(
            with_service(serde_json::json!({"id": "w", "title": "W", "tool": "hook", "access": "admin"}), false)
                .is_err()
        );
        assert!(with_service(serde_json::json!({"id": "W!", "title": "W", "tool": "hook"}), false).is_err());
        assert!(with_service(serde_json::json!({"id": "w", "title": "W", "tool": "hook", "extra": 1}), false).is_err());
    }

    fn with_trigger(trigger: serde_json::Value) -> Result<PluginManifest, PluginError> {
        let mut v = base();
        v["triggers"] = serde_json::json!([trigger]);
        PluginManifest::from_json(&v.to_string())
    }

    #[test]
    fn parses_triggers_watching_a_node_kind() {
        let m = with_trigger(serde_json::json!({
            "id": "file_added",
            "title": "When a file is added",
            "watch": "acme.x",
            "config": {"timeout_seconds": 240},
            "outputs": [{"name": "path", "type": "string"}]
        }))
        .unwrap();
        let trigger = &m.triggers[0];
        assert_eq!((trigger.id.as_str(), trigger.watch.as_str()), ("file_added", "acme.x"));
        assert_eq!(trigger.config["timeout_seconds"], 240);
        assert_eq!(trigger.outputs[0].name, "path");
        assert_eq!(trigger.description, "");

        let defaults = with_trigger(serde_json::json!({"id": "t", "title": "T", "watch": "acme.x"})).unwrap();
        assert_eq!(defaults.triggers[0].config, serde_json::json!({}));
        assert!(PluginManifest::from_json(&base().to_string()).unwrap().triggers.is_empty());
    }

    #[test]
    fn rejects_bad_triggers() {
        let error = |trigger: serde_json::Value| with_trigger(trigger).unwrap_err().to_string();
        assert!(error(serde_json::json!({"id": "t", "title": "T", "watch": "acme.missing"})).contains("node kinds"));
        assert!(error(serde_json::json!({"id": "Bad Id", "title": "T", "watch": "acme.x"})).contains("trigger id"));
        assert!(error(serde_json::json!({"id": "t", "title": " ", "watch": "acme.x"})).contains("title"));
        assert!(
            error(serde_json::json!({"id": "t", "title": "T", "watch": "acme.x", "config": [1]})).contains("object")
        );
        assert!(
            error(serde_json::json!({"id": "t", "title": "T", "watch": "acme.x", "wacth": 1}))
                .contains("unknown field")
        );
        assert!(error(serde_json::json!({"id": "t", "title": "T"})).contains("watch"));

        let mut v = base();
        let trigger = serde_json::json!({"id": "t", "title": "T", "watch": "acme.x"});
        v["triggers"] = serde_json::json!([trigger.clone(), trigger]);
        assert!(PluginManifest::from_json(&v.to_string()).unwrap_err().to_string().contains("duplicate trigger"));
    }

    #[test]
    fn a_manifest_file_made_for_a_newer_graphrt_says_to_update() {
        let dir = std::env::temp_dir().join(format!("graphrt-manifest-hint-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("graphrt-plugin.json");
        let refusal = |manifest: serde_json::Value| {
            std::fs::write(&path, manifest.to_string()).unwrap();
            PluginManifest::from_file(&path).unwrap_err().to_string()
        };

        let mut future_key = base();
        future_key["holograms"] = serde_json::json!([]);
        let message = refusal(future_key);
        assert!(
            message.contains("this plugin uses `holograms`, which this version of graphrt does not know"),
            "{message}"
        );
        assert!(message.contains("update graphrt and try again"), "{message}");
        assert!(message.contains("Details: unknown field `holograms`"), "the parser's words are kept: {message}");

        let mut future_runtime = base();
        future_runtime["runtime"] = "container".into();
        let message = refusal(future_runtime);
        assert!(message.contains("this plugin uses `container`"), "{message}");
        assert!(message.contains("Details: unknown runtime `container`"), "{message}");

        let mut missing_name = base();
        missing_name.as_object_mut().unwrap().remove("name");
        let message = refusal(missing_name);
        assert!(!message.contains("newer graphrt"), "other refusals stay as they are: {message}");
        assert!(message.contains("missing field `name`"), "{message}");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_newer_host_hint_leaves_other_messages_alone() {
        assert_eq!(with_newer_host_hint("plugin `x`: name must be short".into()), "plugin `x`: name must be short");
        assert_eq!(with_newer_host_hint("unknown field `never closed".into()), "unknown field `never closed");
    }

    #[test]
    fn message_size_limit_has_a_ceiling() {
        let mut v = base();
        v["limits"] = serde_json::json!({"max_message_bytes": u64::MAX});
        assert!(PluginManifest::from_json(&v.to_string()).is_err());
        v["limits"] = serde_json::json!({"max_message_bytes": MAX_MESSAGE_BYTES_CEILING});
        assert!(PluginManifest::from_json(&v.to_string()).is_ok());
    }

    #[test]
    fn rejects_unprefixed_kind_and_bad_name() {
        let mut v = base();
        v["nodes"][0]["kind"] = "other.x".into();
        assert!(PluginManifest::from_json(&v.to_string()).is_err());
        // `allow_unprefixed_kinds` allows plain names but never another plugin's namespace.
        v["allow_unprefixed_kinds"] = true.into();
        assert!(PluginManifest::from_json(&v.to_string()).is_err());
        v["nodes"][0]["kind"] = "plain".into();
        assert!(PluginManifest::from_json(&v.to_string()).is_ok());
        let mut v = base();
        v["name"] = "Acme Corp".into();
        assert!(PluginManifest::from_json(&v.to_string()).is_err());
    }

    #[test]
    fn rejects_control_characters_in_kinds_and_tool_names() {
        // Kinds and tool names are printed by `plugin install`, `list` and `info`.
        let mut v = base();
        v["nodes"][0]["kind"] = "acme.x\u{1b}]52;c;SGVsbG8=\u{7}".into();
        assert!(PluginManifest::from_json(&v.to_string()).is_err());
        let mut v = base();
        v["tools"] = serde_json::json!([{"name": "lookup\u{1b}[2J", "description": "x", "parameters": {}}]);
        let error = PluginManifest::from_json(&v.to_string()).unwrap_err().to_string();
        assert!(error.contains("tool name"), "{error}");
    }

    /// `effects` says what a tool does besides answering; a manifest without it
    /// keeps working, a value the host does not know or a repeated one is an error.
    #[test]
    fn tool_effects_are_parsed_and_checked() {
        use graphrt_core::tool::ToolEffect;
        let with_tools = |tools: serde_json::Value| {
            let mut v = base();
            v["tools"] = tools;
            PluginManifest::from_json(&v.to_string())
        };
        let plain = with_tools(serde_json::json!([{"name": "find", "description": "d", "parameters": {}}])).unwrap();
        assert!(plain.tools[0].effects.is_empty() && !plain.tools[0].needs_approval());
        let tools = serde_json::json!([
            {"name": "find", "description": "d", "parameters": {}, "effects": ["read"]},
            {"name": "send_message", "description": "d", "parameters": {}, "effects": ["write", "send"]},
            {"name": "refund", "description": "d", "parameters": {}, "effects": ["pay"]},
        ]);
        let manifest = with_tools(tools).unwrap();
        let effects: Vec<&[ToolEffect]> = manifest.tools.iter().map(|t| t.effects.as_slice()).collect();
        assert_eq!(effects, [&[ToolEffect::Read][..], &[ToolEffect::Write, ToolEffect::Send], &[ToolEffect::Pay]]);
        let approval: Vec<bool> = manifest.tools.iter().map(graphrt_core::tool::ToolSpec::needs_approval).collect();
        assert_eq!(approval, [false, true, true]);
        // Written back, a manifest keeps them.
        let again = PluginManifest::from_json(&serde_json::to_string(&manifest).unwrap()).unwrap();
        assert_eq!(again.tools, manifest.tools);
        let unknown =
            with_tools(serde_json::json!([{"name": "t", "description": "d", "parameters": {}, "effects": ["delete"]}]));
        assert!(unknown.unwrap_err().to_string().contains("delete"));
        let twice = with_tools(
            serde_json::json!([{"name": "t", "description": "d", "parameters": {}, "effects": ["send", "send"]}]),
        );
        assert!(twice.unwrap_err().to_string().contains("effect `send` is listed twice"));
    }

    #[test]
    fn http_credentials_need_tls_and_declared_env() {
        let http = |url: &str, extra: serde_json::Value| {
            let mut v = serde_json::json!({
                "name": "acme", "runtime": "http", "url": url,
                "nodes": [{"kind": "acme.x", "title": "X"}]
            });
            if let (Some(obj), Some(more)) = (v.as_object_mut(), extra.as_object()) {
                for (k, val) in more {
                    obj.insert(k.clone(), val.clone());
                }
            }
            PluginManifest::from_json(&v.to_string())
        };
        // Bearer env must be declared, and sent only over TLS (loopback excepted).
        let token = serde_json::json!({"bearer_token_env": "TOKEN", "permissions": {"env": ["TOKEN"]}});
        assert!(http("http://evil.example/rpc", token.clone()).is_err());
        assert!(http("https://plugins.example/rpc", token.clone()).is_ok());
        assert!(http("http://127.0.0.1:9000/rpc", token.clone()).is_ok());
        assert!(http("http://localhost/rpc", token).is_ok());
        let undeclared = serde_json::json!({"bearer_token_env": "AWS_SECRET_ACCESS_KEY"});
        assert!(http("https://plugins.example/rpc", undeclared).is_err());
        let secrets = serde_json::json!({"permissions": {"secrets": true}});
        assert!(http("http://evil.example/rpc", secrets).is_err());
        assert!(http("http://evil.example/rpc", serde_json::json!({})).is_ok());
    }

    #[test]
    fn wasm_module_and_entrypoint_checksums() {
        let mut v = serde_json::json!({
            "name": "acme", "runtime": "wasm", "module": "../escape.wasm",
            "nodes": [{"kind": "acme.x", "title": "X"}]
        });
        assert!(PluginManifest::from_json(&v.to_string()).is_err());
        v["module"] = "plugin.wasm".into();
        assert!(PluginManifest::from_json(&v.to_string()).is_ok());
        // Checksums that leave the entrypoint unpinned are rejected.
        v["checksums"] = serde_json::json!({"other.txt": "00"});
        assert!(PluginManifest::from_json(&v.to_string()).is_err());
        v["checksums"] = serde_json::json!({"plugin.wasm": "00"});
        assert!(PluginManifest::from_json(&v.to_string()).is_ok());
    }

    #[test]
    fn plugin_paths_must_stay_inside_on_every_platform() {
        for inside in ["run.sh", "./bin/tool", "lib/notes.txt", "a\\b.txt"] {
            assert!(is_inside(inside), "{inside}");
        }
        // `/etc/x` and `\x` are rooted on Windows too (current drive), so they escape there.
        for outside in ["", " ", "/etc/passwd", "\\windows\\x", "../evil", "a/../../b", "a\\..\\b"] {
            assert!(!is_inside(outside), "{outside}");
        }
        #[cfg(windows)]
        for outside in ["C:\\x.exe", "C:x.exe", "C:/x.exe", "\\\\server\\share\\x"] {
            assert!(!is_inside(outside), "{outside}");
        }
    }

    #[test]
    fn loopback_detection() {
        assert!(is_loopback_url("http://localhost:8080/x"));
        assert!(is_loopback_url("http://[::1]:80/"));
        assert!(is_loopback_url("http://user@127.0.0.2/"));
        assert!(!is_loopback_url("http://localhost.evil.example/"));
        assert!(!is_loopback_url("http://10.0.0.1/"));
    }

    #[test]
    fn rejects_unknown_fields_and_bad_paths() {
        let mut v = base();
        v["comand"] = "x".into();
        assert!(PluginManifest::from_json(&v.to_string()).is_err());
        let mut v = base();
        v["checksums"] = serde_json::json!({"../evil": "00"});
        assert!(PluginManifest::from_json(&v.to_string()).is_err());
        let mut v = base();
        v["protocol_version"] = 99.into();
        assert!(PluginManifest::from_json(&v.to_string()).is_err());
    }

    #[test]
    fn min_graphrt_version_refuses_a_plugin_for_a_newer_graphrt() {
        let with = |minimum: &str| {
            let mut v = base();
            v["min_graphrt_version"] = minimum.into();
            PluginManifest::from_json(&v.to_string())
        };
        // The numbers of this build: accepted by a release, and refused by a
        // pre-release (`1.0.0-rc.0`), which is older than them.
        match GRAPHRT_VERSION.split_once('-') {
            None => {
                let manifest = with(GRAPHRT_VERSION).unwrap();
                assert_eq!(manifest.min_graphrt_version.as_deref(), Some(GRAPHRT_VERSION));
            }
            Some((release, _)) => {
                let error = with(release).unwrap_err().to_string();
                assert!(error.contains(&format!("needs graphrt {release} or newer")), "{error}");
            }
        }
        assert!(with("0.1.0").is_ok());
        let error = with("999.0.0").unwrap_err().to_string();
        assert!(error.contains("needs graphrt 999.0.0 or newer"), "{error}");
        assert!(error.contains(&format!("this is graphrt {GRAPHRT_VERSION}")), "{error}");
        assert!(error.contains("upgrade graphrt"), "{error}");
        for bad in ["1.0", "1", ">=1.0.0", "1.0.0-rc.1", "v1.0.0", "1.0.0.0", "1..0", ""] {
            let error = with(bad).unwrap_err().to_string();
            assert!(error.contains("is not a version"), "{bad}: {error}");
        }
        assert_eq!(PluginManifest::from_json(&base().to_string()).unwrap().min_graphrt_version, None);
    }

    #[test]
    fn min_graphrt_version_compares_numbers_and_pre_releases() {
        let check = check_min_graphrt_version;
        assert!(check("1.0.0", "1.0.0").is_ok());
        assert!(check("1.0.0", "1.0.1").is_ok());
        assert!(check("1.2.0", "1.10.0").is_ok(), "numbers, not text");
        assert!(check("1.10.0", "1.2.0").is_err());
        assert!(check("1.0.0", "0.6.5").is_err());
        assert!(check("1.1.0", "1.1.0-rc.1").is_err(), "a pre-release is older than its release");
        assert!(check("1.0.0", "1.1.0-rc.1").is_ok());
        assert!(check(" 1.0.0 ", "1.0.0").is_ok());
    }

    #[test]
    fn process_cwd_and_command_stay_inside_the_plugin_directory() {
        let with = |field: &str, value: &str| {
            let mut v = base();
            v[field] = value.into();
            PluginManifest::from_json(&v.to_string())
        };
        for cwd in [".", "scripts", "./lib/run"] {
            assert!(with("cwd", cwd).is_ok(), "{cwd}");
        }
        for cwd in ["..", "../other", "/tmp", "a/../../b", "\\windows"] {
            let err = with("cwd", cwd).unwrap_err().to_string();
            assert!(err.contains("`cwd`"), "{cwd}: {err}");
        }
        // Documented forms: a bare name on PATH, a path inside the plugin, an absolute system path.
        for command in ["python3", "node", "./bin/plugin", "bin/plugin", "/usr/bin/python3"] {
            assert!(with("command", command).is_ok(), "{command}");
        }
        for command in ["../bin/evil", "./../x", "bin/../../x", "..\\x.exe"] {
            let err = with("command", command).unwrap_err().to_string();
            assert!(err.contains("must not leave the plugin directory"), "{command}: {err}");
        }
    }

    #[test]
    fn parses_http_and_wasm() {
        let http = serde_json::json!({"name": "h", "runtime": "http", "url": "https://p.example.com/rpc"});
        assert!(matches!(PluginManifest::from_json(&http.to_string()).unwrap().runtime, Runtime::Http(_)));
        let bad = serde_json::json!({"name": "h", "runtime": "http", "url": "ftp://x"});
        assert!(PluginManifest::from_json(&bad.to_string()).is_err());
        let wasm = serde_json::json!({"name": "w", "runtime": "wasm", "module": "plugin.wasm"});
        assert!(matches!(PluginManifest::from_json(&wasm.to_string()).unwrap().runtime, Runtime::Wasm(_)));
    }

    #[cfg(feature = "yaml")]
    #[test]
    fn parses_yaml() {
        let m = PluginManifest::from_yaml("name: acme\nruntime: process\ncommand: node\nargs: [p.mjs]\n").unwrap();
        assert_eq!(m.name, "acme");
    }

    #[cfg(feature = "sandbox")]
    fn with_permissions(permissions: serde_json::Value) -> Result<PluginManifest, PluginError> {
        let mut v = base();
        v["permissions"] = permissions;
        PluginManifest::from_json(&v.to_string())
    }

    #[cfg(feature = "sandbox")]
    #[test]
    fn parses_sandbox_declarations() {
        let m = with_permissions(serde_json::json!({
            "domains": ["api.example.com", "*.cdn.example.com", "internal.example.com:8443"],
            "fs": {"read": ["/data/in", "assets"], "write": ["/data/out"]},
            "exec": ["git"],
            "secret_names": ["API_KEY"],
        }))
        .unwrap();
        assert!(m.permissions.declares_sandbox());
        assert_eq!(m.permissions.fs.as_ref().map(|f| f.write.clone()), Some(vec!["/data/out".to_owned()]));
        assert_eq!(m.permissions.exec, Some(ExecPermission::Programs(vec!["git".into()])));
        assert_eq!(
            with_permissions(serde_json::json!({"exec": false})).unwrap().permissions.exec,
            Some(ExecPermission::Any(false))
        );
        assert_eq!(
            with_permissions(serde_json::json!({"exec": true})).unwrap().permissions.exec,
            Some(ExecPermission::Any(true))
        );
        // Plugins from before sandboxes declare nothing.
        assert!(
            !with_permissions(serde_json::json!({"network": true, "env": ["K"]}))
                .unwrap()
                .permissions
                .declares_sandbox()
        );
    }

    #[cfg(feature = "sandbox")]
    #[test]
    fn display_is_a_permission_that_declares_no_sandbox_by_itself() {
        let alone = with_permissions(serde_json::json!({"display": true})).unwrap();
        assert!(alone.permissions.display);
        assert!(!alone.permissions.declares_sandbox(), "display only loosens a sandbox, it does not start one");
        let with_exec = with_permissions(serde_json::json!({"display": true, "exec": ["chromium"]})).unwrap();
        assert!(with_exec.permissions.display && with_exec.permissions.declares_sandbox());
        assert!(!with_permissions(serde_json::json!({"exec": false})).unwrap().permissions.display);
        // Not written back when off, so a manifest that does not use it stays readable by older graphrt.
        let written =
            serde_json::to_value(&with_permissions(serde_json::json!({"exec": false})).unwrap().permissions).unwrap();
        assert!(written.get("display").is_none(), "{written}");
        assert!(with_permissions(serde_json::json!({"display": "yes"})).is_err());
    }

    #[cfg(feature = "sandbox")]
    #[test]
    fn display_is_for_process_plugins_only() {
        let mut v = base();
        v["permissions"] = serde_json::json!({"display": true});
        assert!(PluginManifest::from_json(&v.to_string()).is_ok(), "the base manifest is a process plugin");
        let wasm = serde_json::json!({
            "name": "w", "runtime": "wasm", "module": "plugin.wasm", "permissions": {"display": true}
        });
        let error = PluginManifest::from_json(&wasm.to_string()).unwrap_err().to_string();
        assert!(error.contains("`permissions.display` applies to `runtime: process` only"), "{error}");
    }

    #[cfg(feature = "sandbox")]
    #[test]
    fn a_folder_variable_belongs_to_exactly_one_plugin() {
        // Names that begin with another plugin's name: the pairs of the official plugins.
        let pairs = [
            ("openai", "openai-audio"),
            ("openai", "openai-images"),
            ("openai-audio", "openai-images"),
            ("dropbox", "dropbox-sign"),
            ("replicate", "replicate-video"),
            ("acme", "acme-files"),
            ("a", "a-b"),
        ];
        for (short, long) in pairs {
            let (short_prefix, long_prefix) = (fs_variable_prefix(short).unwrap(), fs_variable_prefix(long).unwrap());
            // Neither prefix starts the other, so a variable of one is never accepted for the other.
            assert!(
                !long_prefix.starts_with(&short_prefix) && !short_prefix.starts_with(&long_prefix),
                "{short} {long}"
            );
            let short_variable = format!("{short_prefix}UPLOAD_DIR");
            let long_variable = format!("{long_prefix}UPLOAD_DIR");
            assert_eq!(fs_variable_owner(&short_variable).as_deref(), Some(short), "{short_variable}");
            assert_eq!(fs_variable_owner(&long_variable).as_deref(), Some(long), "{long_variable}");
            assert_ne!(short_variable, long_variable);
            // The control for the old shape, with one `_`: `openai` read the folder of `openai-audio`.
            let old_long = format!("GRAPHRT_PLUGIN_{}_UPLOAD_DIR", long.to_ascii_uppercase().replace('-', "_"));
            let old_short_prefix = format!("GRAPHRT_PLUGIN_{}_", short.to_ascii_uppercase().replace('-', "_"));
            if long.starts_with(&format!("{short}-")) {
                assert!(old_long.starts_with(&old_short_prefix), "the old shape did not collide for {short} {long}");
            }
            assert_eq!(fs_variable_owner(&old_long), None, "{old_long} is not a folder variable any more");
        }
        // Names that would not map to one prefix get none.
        for unmappable in ["my_plugin", "a--b", "-a", "a-", "UPPER", ""] {
            assert_eq!(fs_variable_prefix(unmappable), None, "{unmappable}");
        }
        assert_eq!(fs_variable_owner("GRAPHRT_PLUGIN_OPENAI_AUDIO__UPLOAD_DIR").as_deref(), Some("openai-audio"));
        assert_eq!(fs_variable_owner("GRAPHRT_PLUGIN_OPENAI__AUDIO_UPLOAD_DIR").as_deref(), Some("openai"));
    }

    #[cfg(feature = "sandbox")]
    #[test]
    fn refuses_bad_sandbox_declarations() {
        let bad = |permissions: serde_json::Value| with_permissions(permissions).unwrap_err().to_string();
        assert!(bad(serde_json::json!({"domains": ["https://a.com"]})).contains("domains"));
        assert!(bad(serde_json::json!({"domains": ["*"]})).contains("domains"));
        assert!(bad(serde_json::json!({"domains": ["a..com"]})).contains("domains"));
        // Subdomains anyone can get: a whole top level domain, a hosting service.
        assert!(bad(serde_json::json!({"domains": ["*.com"]})).contains("other people"));
        assert!(bad(serde_json::json!({"domains": ["*.amazonaws.com"]})).contains("other people"));
        assert!(bad(serde_json::json!({"domains": ["*.s3.amazonaws.com"]})).contains("other people"));
        assert!(bad(serde_json::json!({"domains": ["*.co.uk"]})).contains("other people"));
        assert!(with_permissions(serde_json::json!({"domains": ["*.acme.com", "bucket.s3.amazonaws.com"]})).is_ok());
        assert!(bad(serde_json::json!({"domains": ["a.com/path"]})).contains("domains"));
        assert!(bad(serde_json::json!({"fs": {"read": ["../x"]}})).contains("fs"));
        // A folder named by a variable must be a variable the plugin is told about.
        const OWN: &str = "GRAPHRT_PLUGIN_ACME__UPLOADS_DIR";
        assert!(bad(serde_json::json!({"fs": {"read": [format!("${{{OWN}}}")]}})).contains("permissions.env"));
        assert!(bad(serde_json::json!({"env": [OWN], "fs": {"read": [format!("${{{OWN}")]}})).contains("closing"));
        assert!(bad(serde_json::json!({"env": [OWN], "fs": {"read": [format!("${{{OWN}}}x")]}})).contains("${NAME}"));
        // Only graphrt's own namespace: whatever another program defines is refused even when the manifest lists it in
        // `env`, including the names that look made for the job (`AZURE_CONFIG_DIR`, `GH_CONFIG_DIR`, `TF_DATA_DIR`),
        // and the names of the old shape with one `_` after the plugin.
        for foreign in [
            "HOME",
            "PWD",
            "TMPDIR",
            "PATH",
            "SSH_AUTH_SOCK",
            "XDG_CONFIG_DIR",
            "USERPROFILE",
            "NVM_DIR",
            "CLAUDE_CONFIG_DIR",
            "GIT_DIR",
            "AWS_CONFIG_DIR",
            "AZURE_CONFIG_DIR",
            "GH_CONFIG_DIR",
            "TF_DATA_DIR",
            "ACME_UPLOADS_DIR",
            "GRAPHRT_PLUGIN_PATH",
            "GRAPHRT_PLUGIN_INDEX",
            "GRAPHRT_PLUGIN_ACME_UPLOADS_DIR",
            "GRAPHRT_PLUGIN___UPLOADS_DIR",
            "GRAPHRT_PLUGIN_ACME__DIR",
        ] {
            assert!(fs_path_variable(&format!("${{{foreign}}}")).is_err(), "{foreign}");
            let error = bad(serde_json::json!({"env": [foreign], "fs": {"read": [format!("${{{foreign}}}")]}}));
            assert!(error.contains("not a folder variable of graphrt"), "{foreign}: {error}");
        }
        // Another plugin's name in the variable is refused, also when it begins with this plugin's name: `acme-files`
        // is not `acme`, and `acme` has no right to the folder of `acme-files`.
        for other in [
            "GRAPHRT_PLUGIN_OTHER__UPLOADS_DIR",
            "GRAPHRT_PLUGIN_ACMEX__UPLOADS_DIR",
            "GRAPHRT_PLUGIN_ACME_FILES__UPLOADS_DIR",
        ] {
            let error = bad(serde_json::json!({"env": [other], "fs": {"read": [format!("${{{other}}}")]}}));
            assert!(error.contains("must start with `GRAPHRT_PLUGIN_ACME__`"), "{other}: {error}");
        }
        // The control: the same shape with graphrt's namespace and the plugin's name loads.
        assert!(with_permissions(serde_json::json!({"env": [OWN], "fs": {"read": [format!("${{{OWN}}}")]}})).is_ok());
        assert_eq!(fs_path_variable(&format!("${{{OWN}}}/in")), Ok(Some(OWN)));
        assert_eq!(fs_path_variable("/srv/in"), Ok(None));
        assert!(bad(serde_json::json!({"fs": {"write": [" "]}})).contains("fs"));
        assert!(bad(serde_json::json!({"fs": {"scratch": []}})).contains("scratch"));
        assert!(bad(serde_json::json!({"exec": [""]})).contains("exec"));
        assert!(bad(serde_json::json!({"secret_names": ["a b"]})).contains("secret_names"));
        assert!(bad(serde_json::json!({"secrets": true, "secret_names": ["A"]})).contains("secret_names"));
        // `inherit_env` would hand over every host variable.
        let mut v = base();
        v["inherit_env"] = true.into();
        v["permissions"] = serde_json::json!({"exec": false});
        assert!(PluginManifest::from_json(&v.to_string()).unwrap_err().to_string().contains("inherit_env"));
    }

    #[cfg(feature = "sandbox")]
    #[test]
    fn network_fs_and_exec_declarations_belong_to_process_plugins() {
        let mut v = serde_json::json!({
            "name": "w", "runtime": "wasm", "module": "m.wasm",
            "permissions": {"domains": ["a.com"]}
        });
        assert!(PluginManifest::from_json(&v.to_string()).unwrap_err().to_string().contains("process"));
        v["permissions"] = serde_json::json!({"secret_names": ["K"]});
        assert!(PluginManifest::from_json(&v.to_string()).is_ok());
    }

    #[cfg(feature = "sandbox")]
    #[test]
    fn exec_entries_take_a_folder_variable_a_plugin_path_and_a_one_segment_star() {
        let var = "GRAPHRT_PLUGIN_ACME__BROWSERS_DIR";
        let with =
            |exec: serde_json::Value, env: &[&str]| with_permissions(serde_json::json!({"exec": exec, "env": env}));
        for ok in [
            "git",
            "/usr/bin/git",
            "node_modules/browsers/chrome",
            "browsers/chromium-*/chrome",
            "${GRAPHRT_PLUGIN_ACME__BROWSERS_DIR}",
            "${GRAPHRT_PLUGIN_ACME__BROWSERS_DIR}/chromium-*/chrome-linux",
        ] {
            assert!(with(serde_json::json!([ok]), &[var]).is_ok(), "{ok}");
        }
        for (bad, why) in [
            ("${GRAPHRT_PLUGIN_ACME__BROWSERS_DIR}/../x", "`..`"),
            ("browsers/../../x", "`..`"),
            ("${GRAPHRT_PLUGIN_OTHER__X_DIR}", "must start with"),
            ("${GRAPHRT_PLUGIN_ACME__BROWSERS_DIR}/c-**/x", "`**`"),
            ("${GRAPHRT_PLUGIN_ACME__BROWSERS_DIR}/c-?/x", "no other pattern character"),
            ("${GRAPHRT_PLUGIN_ACME__BROWSERS_DIR}/c-[0-9]/x", "no other pattern character"),
            ("g*t", "allowed only after a folder variable"),
            ("/usr/bin/g*", "allowed only after a folder variable"),
        ] {
            let error = with(serde_json::json!([bad]), &[var]).unwrap_err().to_string();
            assert!(error.contains(why), "{bad}: {error}");
        }
        // The variable is listed in `env`, as `fs` needs it to be.
        let error = with(serde_json::json!(["${GRAPHRT_PLUGIN_ACME__BROWSERS_DIR}/x"]), &[]).unwrap_err().to_string();
        assert!(error.contains("permissions.env"), "{error}");
    }

    #[cfg(feature = "sandbox")]
    #[test]
    fn domain_entries_match_hosts_and_ports() {
        assert!(domain_matches("api.example.com", "api.example.com", 443));
        assert!(domain_matches("API.Example.com", "api.example.com.", 443));
        assert!(!domain_matches("api.example.com", "api.example.com", 80));
        assert!(!domain_matches("api.example.com", "evil-api.example.com", 443));
        assert!(!domain_matches("api.example.com", "api.example.com.evil.com", 443));
        assert!(domain_matches("api.example.com:8443", "api.example.com", 8443));
        assert!(!domain_matches("api.example.com:8443", "api.example.com", 443));
        assert!(domain_matches("*.example.com", "a.b.example.com", 443));
        assert!(!domain_matches("*.example.com", "example.com", 443));
        assert!(!domain_matches("*.example.com", "badexample.com", 443));
    }
}
