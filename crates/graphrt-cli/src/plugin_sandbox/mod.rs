//! The sandbox of process plugins (`--plugin-sandbox`, feature `plugin-sandbox`).
//!
//! A plugin that declares `permissions.domains`, `fs` or `exec` is started
//! through the graphrt binary itself: `graphrt __plugin-sandbox-exec <plugin
//! command>` confines its own process and then replaces itself with the plugin,
//! so the plugin starts already confined and the library keeps
//! `forbid(unsafe_code)`. The confinement, on Linux:
//!
//! - **files**: Landlock allows reading the system's libraries and the plugin's
//!   own directory, writing a private scratch directory, plus the folders the
//!   manifest lists. Everything else, such as `~/.ssh` and `~/.aws`, is refused.
//! - **programs**: Landlock allows starting the plugin's own program and the ones
//!   `exec` lists.
//! - **network**: with nothing declared, no sockets at all. With `domains`,
//!   TCP only to a local proxy ([`proxy`]) that tunnels the declared hosts,
//!   no datagrams. `network: true` alone leaves the network open.
//! - **kernel**: seccomp refuses `ptrace`, `mount`, `bpf` and the like.
//!
//! What the choice was made against is in `docs/plugin-sandbox.md`.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod plan;
#[cfg(target_os = "linux")]
mod proxy;

use std::ffi::OsString;
use std::path::PathBuf;

use futures::future::BoxFuture;
use graphrt_plugin::{Permissions, PluginSandbox, SandboxLaunch, SandboxRequest};

#[cfg(target_os = "linux")]
pub use plan::{Net, Plan};

/// The first argument of the helper process.
pub const HELPER_ARG: &str = "__plugin-sandbox-exec";

/// The environment variable that carries the plan to the helper.
#[cfg(target_os = "linux")]
const PLAN_ENV: &str = "GRAPHRT_PLUGIN_SANDBOX_PLAN";

/// The sandbox backend of the graphrt CLI.
#[derive(Clone, Debug)]
pub struct ProcessSandbox {
    helper: PathBuf,
}

impl ProcessSandbox {
    /// A sandbox whose helper is this executable (the `graphrt` binary).
    ///
    /// @throws std::io::Error - The path of this executable is not known.
    pub fn new() -> std::io::Result<Self> {
        std::env::current_exe().map(|helper| Self { helper })
    }

    /// A sandbox whose helper is `helper`, an executable that runs
    /// [`run_helper`] first thing in `main` (for tests and embedders).
    pub fn with_helper(helper: impl Into<PathBuf>) -> Self {
        Self { helper: helper.into() }
    }
}

impl PluginSandbox for ProcessSandbox {
    fn check(&self, permissions: &Permissions) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            let support = linux::Support::detect();
            if permissions.domains.is_empty() { support.files() } else { support.proxy() }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = permissions;
            Err(format!(
                "plugin sandboxes exist for Linux only so far, this is {}",
                match std::env::consts::OS {
                    "macos" => "macOS",
                    "windows" => "Windows",
                    other => other,
                }
            ))
        }
    }

    fn limits(&self, permissions: &Permissions) -> Vec<String> {
        let mut limits = Vec::new();
        if !permissions.domains.is_empty() {
            limits.push(
                "`domains` keeps an honest plugin to its hosts, it does not stop a hostile one: Landlock limits \
                 connections to the proxy's port, not to its address"
                    .to_owned(),
            );
            #[cfg(target_os = "linux")]
            if permissions.domains.iter().any(|d| proxy::names_a_local_address(d)) {
                limits.push(
                    "`domains` names this machine or an IP address, so private addresses are reachable".to_owned(),
                );
            }
        }
        if permissions.exec.is_some() {
            limits.push(
                "`exec` is a guard rail: a hostile plugin can still run a program it can read through the dynamic \
                 loader (what it starts stays confined)"
                    .to_owned(),
            );
        }
        limits
    }

    fn launch<'a>(&'a self, request: &'a SandboxRequest<'a>) -> BoxFuture<'a, Result<SandboxLaunch, String>> {
        Box::pin(async move { self.launch_confined(request).await })
    }
}

impl ProcessSandbox {
    #[cfg(target_os = "linux")]
    async fn launch_confined(&self, request: &SandboxRequest<'_>) -> Result<SandboxLaunch, String> {
        let scratch =
            Scratch::create(request.plugin).map_err(|e| format!("cannot create its scratch directory: {e}"))?;
        let mut env: Vec<(String, String)> = Vec::new();
        let mut helper_env: Vec<(String, String)> = Vec::new();
        let net = match plan::wanted_net(request.permissions) {
            Net::Proxy { .. } => {
                let proxy = proxy::Proxy::start(request.plugin, request.permissions.domains.clone())
                    .await
                    .map_err(|e| format!("cannot start its network proxy: {e}"))?;
                let port = proxy.port();
                let url = format!("http://127.0.0.1:{port}");
                for name in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
                    env.push((name.to_owned(), url.clone()));
                }
                // Nothing bypasses the proxy; Node reads these variables only when asked.
                env.push(("NO_PROXY".to_owned(), String::new()));
                env.push(("no_proxy".to_owned(), String::new()));
                env.push(("NODE_USE_ENV_PROXY".to_owned(), "1".to_owned()));
                scratch.keep(proxy);
                Net::Proxy { port }
            }
            other => other,
        };
        let plan = plan::build(request, scratch.path(), net, std::env::var_os("PATH").as_deref())?;
        let plan_json = serde_json::to_string(&plan).map_err(|e| format!("cannot write its sandbox plan: {e}"))?;
        // Only the helper sees the plan: it is removed before the plugin runs.
        helper_env.push((PLAN_ENV.to_owned(), plan_json));
        let tmp = scratch.path().display().to_string();
        for name in ["TMPDIR", "TMP", "TEMP"] {
            env.push((name.to_owned(), tmp.clone()));
        }
        // The plugin directory is read only: Python would only fail to write its caches.
        env.push(("PYTHONDONTWRITEBYTECODE".to_owned(), "1".to_owned()));
        Ok(SandboxLaunch {
            program: self.helper.clone(),
            args: vec![OsString::from(HELPER_ARG)],
            env,
            helper_env,
            guard: Box::new(scratch),
        })
    }

    #[cfg(not(target_os = "linux"))]
    async fn launch_confined(&self, _request: &SandboxRequest<'_>) -> Result<SandboxLaunch, String> {
        // `check` already said no: nothing starts through the helper.
        let _helper = &self.helper;
        Err("plugin sandboxes exist for Linux only so far".to_owned())
    }
}

/// A private writable directory of one plugin process, and what lives with it.
/// Removed when dropped.
#[cfg(target_os = "linux")]
struct Scratch {
    path: PathBuf,
    kept: std::sync::Mutex<Vec<Box<dyn std::any::Any + Send>>>,
}

#[cfg(target_os = "linux")]
impl Scratch {
    fn create(plugin: &str) -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = format!("graphrt-sandbox-{}-{plugin}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        // Fails when the name exists, so nobody else's directory is used.
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self { path, kept: std::sync::Mutex::new(Vec::new()) })
    }

    fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Keep `value` (the proxy) alive as long as the directory.
    fn keep(&self, value: impl std::any::Any + Send) {
        if let Ok(mut kept) = self.kept.lock() {
            kept.push(Box::new(value));
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.path) {
            eprintln!("graphrt: cannot remove the sandbox scratch directory `{}`: {e}", self.path.display());
        }
    }
}

/// The helper: when this process was started as `graphrt __plugin-sandbox-exec
/// <program> <args>`, confine it as `$GRAPHRT_PLUGIN_SANDBOX_PLAN` says and
/// replace it with the program. Call it first thing in `main`. `None`: this is
/// not the helper. `Some(code)`: the helper could not run the program, and the
/// process should exit with `code` (the program never ran unconfined).
pub fn run_helper() -> Option<u8> {
    let mut args = std::env::args_os();
    let _executable = args.next();
    if args.next().as_deref() != Some(std::ffi::OsStr::new(HELPER_ARG)) {
        return None;
    }
    let program: Vec<OsString> = args.collect();
    Some(match confine_and_exec(&program) {
        Ok(never) => match never {},
        Err(message) => {
            eprintln!("graphrt sandbox: {message}");
            126
        }
    })
}

#[cfg(target_os = "linux")]
fn confine_and_exec(program: &[OsString]) -> Result<std::convert::Infallible, String> {
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    let (command, args) = program.split_first().ok_or("no program to run")?;
    let json = std::env::var(PLAN_ENV).map_err(|_| "no sandbox plan".to_owned())?;
    let plan: Plan = serde_json::from_str(&json).map_err(|e| format!("bad sandbox plan: {e}"))?;
    let plugin_env: Vec<(String, String)> = match std::env::var(graphrt_plugin::SANDBOX_PLUGIN_ENV) {
        Ok(json) => serde_json::from_str(&json).map_err(|e| format!("bad plugin environment: {e}"))?,
        Err(_) => return Err("no plugin environment".to_owned()),
    };
    linux::apply(&plan)?;
    // Only now does the plugin get its environment, so nothing of the manifest (`LD_PRELOAD`)
    // ran before the confinement. It is not told how it is confined: the plan is not passed on.
    let error = std::process::Command::new(command).args(args).env_clear().envs(plugin_env).exec();
    Err(format!("cannot run {}: {error}", Path::new(command).display()))
}

#[cfg(not(target_os = "linux"))]
fn confine_and_exec(_program: &[OsString]) -> Result<std::convert::Infallible, String> {
    Err("plugin sandboxes exist for Linux only so far".to_owned())
}
