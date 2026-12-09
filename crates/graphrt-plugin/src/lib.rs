//! # graphrt-plugin
//!
//! Plug-and-play extensions for graphrt. A plugin is a directory with a
//! `graphrt-plugin.json` (or `.yaml`) manifest that adds node kinds and tools,
//! implemented by:
//!
//! - **process**: an executable in any language speaking newline-delimited
//!   JSON-RPC 2.0 over stdio (started lazily, restarted after crashes; or kept
//!   warm by a [`ProcessPool`], see [`PluginHost::with_pool`]);
//! - **http**: a remote service receiving JSON-RPC over `POST`;
//! - **wasm** (or any custom runtime): a [`PluginLoader`] registered on the host.
//!
//! ```no_run
//! # async fn demo() -> Result<(), graphrt_plugin::PluginError> {
//! use graphrt_core::{Registry, tool::ToolRegistry};
//! use graphrt_plugin::{PluginHost, default_plugin_paths};
//!
//! let mut host = PluginHost::new();
//! host.load_dirs(&default_plugin_paths())?;
//! let mut registry = Registry::with_builtins();
//! let mut tools = ToolRegistry::new();
//! host.register(&mut registry, &mut tools)?;
//! # Ok(()) }
//! ```
//!
//! The protocol and manifest format are specified in `docs/plugins.md`.

#[cfg(all(feature = "sandbox", feature = "yank-disable"))]
pub mod approval;
#[cfg(feature = "catalog-index")]
pub mod catalog;
#[cfg(feature = "catalog-signature")]
pub mod catalog_signature;
mod conn;
#[cfg(feature = "yank-disable")]
mod disabled;
mod discover;
#[cfg(feature = "environments")]
pub mod environment;
mod error;
#[cfg(feature = "files")]
mod files;
mod host;
#[cfg(feature = "http")]
mod http;
mod manifest;
#[cfg(feature = "catalog-signature")]
pub mod marketplace;
#[cfg(feature = "mcp-presets")]
pub mod mcp_preset;
mod node;
#[cfg(feature = "process")]
mod pool;
#[cfg(feature = "process")]
mod process;
mod protocol;
mod render;
#[cfg(feature = "yank-disable")]
mod revoke;
#[cfg(feature = "sandbox")]
mod sandbox;
#[cfg(feature = "yank-disable")]
mod state;
mod trace;
mod transport;
#[cfg(feature = "uv-environments")]
pub mod uv_environments;

pub use conn::{Connection, NotifySink};
#[cfg(feature = "yank-disable")]
pub use disabled::{Reconciled, format_utc_seconds, reconcile_installed};
pub use discover::InstallReview;
pub use discover::{
    DISABLED_MARKER, DisabledPlugin, Discovery, PLUGIN_PATH_ENV, default_install_dir, default_plugin_paths, discover,
    discover_all, install_from_dir, install_from_dir_with, sha256_file, verify_checksums,
};
#[cfg(feature = "yank-disable")]
pub use discover::{DisabledMarker, MarkerSource};
#[cfg(feature = "git")]
pub use discover::{install_from_git, install_from_git_subdir, install_from_git_subdir_with, install_from_git_with};
#[cfg(feature = "environments")]
pub use environment::{Environment, EnvironmentProvider, LockfileKind};
pub use error::{CallError, PluginError};
#[cfg(feature = "files")]
pub use files::{FILE_OUT_KEY, MAX_FILES_PER_REQUEST, MAX_INLINE_FILE_BYTES, PluginFileStore};
#[cfg(feature = "sandbox")]
pub use graphrt_core::plugin_sandbox::SandboxMode;
pub use host::{LoadedPlugin, PluginHost, PluginInfo, PluginLoader};
#[cfg(feature = "http")]
pub use http::HttpTransport;
#[cfg(feature = "mcp-presets")]
pub use manifest::McpRuntime;
#[cfg(feature = "files")]
pub use manifest::{DEFAULT_MAX_FILE_BYTES, FileAccess, MAX_FILE_BYTES_CEILING};
#[cfg(feature = "sandbox")]
pub use manifest::{ExecPermission, FS_VARIABLE_PREFIX, FsPermissions, domain_matches, fs_path_variable};
pub use manifest::{
    HttpRuntime, Limits, LoadedManifest, MANIFEST_FILES, PROTOCOL_VERSION, Permissions, PluginManifest, ProcessRuntime,
    Runtime, TriggerDescriptor, WasmRuntime, is_valid_name, manifest_in,
};
pub use manifest::{SERVICE_EVENTS, ServiceDescriptor};
#[cfg(feature = "mcp-presets")]
pub use mcp_preset::{McpApproval, McpApprovalDefault, McpAuth, McpServerSpec, McpTransportKind, PluginTemplate};
#[cfg(feature = "process")]
pub use pool::{MAX_POOL_SIZE, PoolConfig, ProcessPool};
#[cfg(feature = "process")]
pub use process::{DEFAULT_PASS_ENV, MAX_CONSECUTIVE_TIMEOUTS, ProcessTransport};
pub use protocol::Notification;
pub use render::{SecretExposure, collect_selectors, render_config};
#[cfg(feature = "yank-disable")]
pub use revoke::Revoker;
#[cfg(feature = "sandbox")]
pub use sandbox::{PluginSandbox, SANDBOX_PLUGIN_ENV, SandboxLaunch, SandboxRequest, SandboxSetup};
#[cfg(feature = "yank-disable")]
pub use state::{
    InstallRecord, InstallSource, PluginRecord, PluginState, QUARANTINE_DIR_SUFFIX, STATE_DIR_SUFFIX, Stored,
    write_file_atomically,
};
pub use transport::{HOST_FEATURES, IoTransport, Transport};
