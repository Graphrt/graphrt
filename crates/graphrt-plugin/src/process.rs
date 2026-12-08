//! Child-process plugins: lazy start, crash detection and restart with backoff.

use std::collections::VecDeque;
use std::fmt;
use std::path::{Path, PathBuf};
#[cfg(feature = "timeout-diagnosis")]
use std::sync::atomic::AtomicU32;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::BoxFuture;
#[cfg(any(windows, test))]
use graphrt_core::child_env::apply_env_fixes;
use graphrt_core::child_env::{EnvFix, host_env_fixes, set_child_env_with};
use graphrt_core::node::Clock;
use tokio::io::AsyncReadExt;

use crate::conn::{Connection, NotifySink};
use crate::discover::verify_checksums;
use crate::error::CallError;
use crate::manifest::{LoadedManifest, ProcessRuntime};
#[cfg(feature = "sandbox")]
use crate::sandbox::{SandboxLaunch, SandboxRequest};

/// How a sandbox starts the process, when the host has one.
#[cfg(feature = "sandbox")]
type Launch = SandboxLaunch;
/// Without the `sandbox` feature no process is started through a sandbox.
#[cfg(not(feature = "sandbox"))]
type Launch = ();
use crate::transport::{INITIALIZE_TIMEOUT, Transport, check_initialize, initialize_params, with_timeout_diagnosed};

/// Host variables always passed to plugin processes (shared with stdio MCP
/// servers; see [`graphrt_core::child_env`]).
pub use graphrt_core::child_env::DEFAULT_PASS_ENV;

/// How much plugin stderr is kept for diagnostics.
const STDERR_TAIL_BYTES: usize = 64 * 1024;

/// How much of the stderr tail a crash report quotes.
const CRASH_STDERR_BYTES: usize = 2048;

/// How much of the stderr tail a timeout report quotes.
#[cfg(feature = "timeout-diagnosis")]
const TIMEOUT_STDERR_BYTES: usize = 1024;

/// Upper bound of the restart backoff.
const MAX_BACKOFF: Duration = Duration::from_secs(5);

/// Consecutive request timeouts after which a plugin process is considered
/// wedged and is killed; the next request starts a fresh process.
pub const MAX_CONSECUTIVE_TIMEOUTS: u64 = 3;

struct Live {
    conn: Arc<Connection>,
    init: serde_json::Value,
}

/// Supervises one plugin process.
pub struct ProcessTransport {
    plugin: LoadedManifest,
    runtime: ProcessRuntime,
    live: tokio::sync::Mutex<Option<Live>>,
    /// Consecutive failed starts / crashes, used for backoff.
    failures: AtomicU64,
    /// Consecutive request timeouts of the current process.
    timeouts: AtomicU64,
    /// A kill was requested while the connection lock was busy; the next
    /// `connection()` call performs it before handing out the process.
    kill_pending: Mutex<Option<String>>,
    /// Fast-path flag mirroring `kill_pending.is_some()`.
    kill_requested: AtomicBool,
    stderr: Arc<Mutex<VecDeque<u8>>>,
    /// How the last process exited (code or signal), for crash reports.
    exit_status: Arc<Mutex<Option<String>>>,
    /// Id of the current process (0 when unknown), for timeout reports.
    #[cfg(feature = "timeout-diagnosis")]
    pid: AtomicU32,
}

impl fmt::Debug for ProcessTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProcessTransport")
            .field("plugin", &self.plugin.manifest.name)
            .field("command", &self.runtime.command)
            .finish_non_exhaustive()
    }
}

impl ProcessTransport {
    pub fn new(plugin: LoadedManifest, runtime: ProcessRuntime) -> Self {
        Self {
            plugin,
            runtime,
            live: tokio::sync::Mutex::new(None),
            failures: AtomicU64::new(0),
            timeouts: AtomicU64::new(0),
            kill_pending: Mutex::new(None),
            kill_requested: AtomicBool::new(false),
            stderr: Arc::new(Mutex::new(VecDeque::new())),
            exit_status: Arc::new(Mutex::new(None)),
            #[cfg(feature = "timeout-diagnosis")]
            pid: AtomicU32::new(0),
        }
    }

    /// Kill the current process (if any). The next request starts a new one.
    ///
    /// When the connection lock is busy the kill is recorded and performed by the
    /// next `connection()` call, so a wedged process is never silently kept.
    pub(crate) fn kill_current(&self, reason: &str) {
        match self.live.try_lock() {
            Ok(mut live) => {
                if let Some(l) = live.take() {
                    // Closing fails in-flight requests; once they release the connection
                    // its guard kills the process group.
                    l.conn.close(reason);
                }
            }
            Err(_) => {
                *self.kill_pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reason.to_owned());
                self.kill_requested.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Stop the current process (if any) as soon as the connection lock is free.
    ///
    /// For a stop that nothing follows up on (an idle pool): a kill that
    /// [`Self::kill_current`] leaves pending only runs on the next request, so
    /// the process would stay up while the lock was busy for a moment, even
    /// just for an [`Self::is_ready`] check.
    pub(crate) async fn stop(&self, reason: &str) {
        let mut live = self.live.lock().await;
        self.kill_requested.store(false, Ordering::SeqCst);
        self.kill_pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(l) = live.take() {
            l.conn.close(reason);
        }
    }

    /// The last bytes the plugin wrote to stderr.
    pub fn stderr_tail(&self) -> String {
        stderr_text(&self.stderr, CRASH_STDERR_BYTES)
    }

    /// Recent `log` notifications of the running process.
    pub async fn recent_logs(&self) -> Vec<String> {
        self.live.lock().await.as_ref().map(|l| l.conn.recent_logs()).unwrap_or_default()
    }

    /// Whether a started, initialized process is up right now (`false` while
    /// one is starting).
    pub fn is_ready(&self) -> bool {
        self.live.try_lock().is_ok_and(|live| live.as_ref().is_some_and(|l| !l.conn.is_closed()))
    }

    /// The live connection, starting the process if needed (for the pool's keeper).
    pub(crate) async fn started(&self, clock: &Arc<dyn Clock>) -> Result<Arc<Connection>, CallError> {
        self.connection(clock).await.map(|(conn, _init)| conn)
    }

    /// Return a live, initialized connection, starting the process if needed.
    async fn connection(&self, clock: &Arc<dyn Clock>) -> Result<(Arc<Connection>, serde_json::Value), CallError> {
        let mut live = self.live.lock().await;
        if self.kill_requested.swap(false, Ordering::SeqCst) {
            let reason = self.kill_pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
            if let Some(l) = live.take() {
                l.conn.close(reason.as_deref().unwrap_or("plugin restart requested"));
            }
        }
        if let Some(l) = live.as_ref() {
            if !l.conn.is_closed() {
                return Ok((l.conn.clone(), l.init.clone()));
            }
            *live = None;
        }
        if let Some(backoff) = restart_backoff(self.failures.load(Ordering::SeqCst))
            && clock.supports_timers()
        {
            clock.sleep(backoff).await;
        }
        let started = self.start(clock).await;
        match started {
            Ok(l) => {
                let out = (l.conn.clone(), l.init.clone());
                *live = Some(l);
                Ok(out)
            }
            Err(e) => {
                self.failures.fetch_add(1, Ordering::SeqCst);
                Err(e)
            }
        }
    }

    /// Start the process and run the `initialize` handshake.
    async fn start(&self, clock: &Arc<dyn Clock>) -> Result<Live, CallError> {
        verify_checksums(&self.plugin).map_err(|e| CallError::Start(e.to_string()))?;
        let program = self.program()?;
        #[cfg(feature = "sandbox")]
        let launch = self.sandbox_launch(&program).await?;
        #[cfg(not(feature = "sandbox"))]
        let launch: Option<Launch> = None;
        let mut child = self
            .command(&program, launch.as_ref())
            .spawn()
            .map_err(|e| CallError::Start(format!("cannot run `{}`: {e}", self.runtime.command)))?;
        let pid = child.id();
        #[cfg(feature = "timeout-diagnosis")]
        self.pid.store(pid.unwrap_or(0), Ordering::SeqCst);
        if let Ok(mut status) = self.exit_status.lock() {
            *status = None;
        }
        let stdin = child.stdin.take().ok_or_else(|| CallError::Start("no stdin pipe".into()))?;
        let stdout = child.stdout.take().ok_or_else(|| CallError::Start("no stdout pipe".into()))?;
        if let Some(stderr) = child.stderr.take() {
            self.collect_stderr(stderr);
        }
        // The guard owns the child: dropping the connection kills the process group.
        let kill_tx = supervise(child, pid, self.exit_status.clone());
        // The sandbox's proxy and scratch directory live as long as the process.
        #[cfg(feature = "sandbox")]
        let guard: Box<dyn std::any::Any + Send + Sync> = Box::new((kill_tx, launch.map(|launch| launch.guard)));
        #[cfg(not(feature = "sandbox"))]
        let guard: Box<dyn std::any::Any + Send + Sync> = Box::new(kill_tx);
        let max_message_bytes = self.plugin.manifest.limits.max_message_bytes;
        let conn =
            Arc::new(Connection::with_guard(stdout, stdin, max_message_bytes, Some(guard), Some(self.crash_detail())));
        conn.set_label(&self.plugin.manifest.name);
        let init = initialize(&conn, clock, max_message_bytes, |id| self.diagnosis(&conn, id)).await?;
        Ok(Live { conn, init })
    }

    /// What a timeout report says about request `id` on `conn`: the process
    /// (running or how it exited), the request's write state, the last bytes
    /// read from stdout and the stderr tail.
    #[cfg(feature = "timeout-diagnosis")]
    fn diagnosis(&self, conn: &Connection, id: &str) -> Option<String> {
        let process = match self.exit_status.lock().ok().and_then(|s| s.clone()) {
            Some(exited) => exited,
            None => match self.pid.load(Ordering::SeqCst) {
                0 => "process still running".to_owned(),
                pid => format!("process {pid} still running"),
            },
        };
        let stderr = stderr_text(&self.stderr, TIMEOUT_STDERR_BYTES);
        let stderr = if stderr.is_empty() { "stderr empty".to_owned() } else { format!("stderr: {stderr}") };
        Some(format!("{process}; {}; {stderr}", conn.diagnose(id)))
    }

    #[cfg(not(feature = "timeout-diagnosis"))]
    #[inline(always)]
    fn diagnosis(&self, _conn: &Connection, _id: &str) -> Option<String> {
        None
    }

    /// The program to run. A relative command with a path separator
    /// (`./bin/plugin`) is relative to the plugin directory; a bare name
    /// (`python3`) is looked up on PATH.
    fn program(&self) -> Result<PathBuf, CallError> {
        #[cfg(feature = "environments")]
        if let Some(environment) = &self.runtime.environment {
            return self.runtime.prepared.clone().ok_or_else(|| {
                CallError::Start(format!(
                    "plugin `{}` declares a {} environment that this host did not prepare \
                     (run it with `graphrt run` or `graphrt serve`, or prepare it with `graphrt plugin prepare`)",
                    self.plugin.manifest.name,
                    environment.label()
                ))
            });
        }
        let command = Path::new(&self.runtime.command);
        // `has_root` too: on Windows `/usr/bin/x` is "relative" (no drive) but rooted.
        let in_plugin_dir = command.is_relative() && !command.has_root() && command.components().count() > 1;
        if !in_plugin_dir {
            return Ok(command.to_path_buf());
        }
        let program = self.plugin.dir.join(command);
        // A symlinked entrypoint could point anywhere, bypassing checksums.
        let meta = std::fs::symlink_metadata(&program)
            .map_err(|e| CallError::Start(format!("cannot stat `{}`: {e}", self.runtime.command)))?;
        if meta.file_type().is_symlink() {
            return Err(CallError::Start(format!(
                "`{}` is a symlink; plugin entrypoints must be files",
                self.runtime.command
            )));
        }
        Ok(program)
    }

    /// The configured command: arguments, working directory, environment,
    /// piped stdio and its own process group.
    fn command(&self, program: &Path, launch: Option<&Launch>) -> tokio::process::Command {
        self.command_with(program, launch, host_env_fixes())
    }

    /// Prepare the sandbox of this start, when the host confines the plugin.
    /// A sandbox that cannot be set up stops the start: the plugin never runs
    /// without the confinement it was loaded with.
    #[cfg(feature = "sandbox")]
    async fn sandbox_launch(&self, program: &Path) -> Result<Option<SandboxLaunch>, CallError> {
        let Some(setup) = &self.runtime.sandbox else { return Ok(None) };
        let name = &self.plugin.manifest.name;
        let cwd = match &self.runtime.cwd {
            Some(rel) => self.plugin.resolve(rel),
            None => self.plugin.dir.clone(),
        };
        #[cfg(feature = "files")]
        let (files_dir, files_write) = {
            match crate::files::FilePolicy::of(&self.plugin.manifest).local_dir() {
                Some(write) => {
                    let dir = crate::files::ensure_exchange_base(name).map_err(|e| {
                        CallError::Start(format!("plugin `{name}`: cannot create its file directory: {e}"))
                    })?;
                    (Some(dir), write)
                }
                None => (None, false),
            }
        };
        #[cfg(not(feature = "files"))]
        let (files_dir, files_write) = (None, false);
        let request = SandboxRequest {
            plugin: name,
            dir: &self.plugin.dir,
            cwd: &cwd,
            program,
            args: &self.runtime.args,
            permissions: &self.plugin.manifest.permissions,
            files_dir,
            files_write,
        };
        setup
            .backend()
            .launch(&request)
            .await
            .map(Some)
            .map_err(|e| CallError::Start(format!("plugin `{name}`: cannot set up its sandbox: {e}")))
    }

    /// [`Self::command`] with explicit AppImage `fixes` (see `graphrt_core::child_env`).
    fn command_with(&self, program: &Path, launch: Option<&Launch>, fixes: &[EnvFix]) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(&self.runtime.args);
        let cwd = match &self.runtime.cwd {
            Some(rel) => self.plugin.resolve(rel),
            None => self.plugin.dir.clone(),
        };
        cmd.current_dir(&cwd);
        let pass_env = self.plugin.manifest.permissions.env.iter().map(String::as_str);
        set_child_env_with(cmd.as_std_mut(), self.runtime.inherit_env, pass_env, fixes);
        #[cfg(feature = "environments")]
        if let Some(environment) = &self.runtime.environment
            && let Some(python_path) = crate::environment::python_path_value(environment, &self.plugin.dir)
        {
            cmd.env("PYTHONPATH", python_path);
        }
        cmd.envs(&self.runtime.env);
        cmd.env("GRAPHRT_PLUGIN", &self.plugin.manifest.name);
        cmd.env("GRAPHRT_PLUGIN_PROTOCOL", crate::manifest::PROTOCOL_VERSION.to_string());
        // Through a sandbox the helper starts first, confines itself, then runs the plugin.
        // The sandbox's own variables (proxy, scratch directory) come after the manifest's:
        // a plugin cannot point its proxy elsewhere.
        #[cfg(feature = "sandbox")]
        let mut cmd = match launch {
            Some(launch) => through_helper(cmd, launch, program),
            None => cmd,
        };
        #[cfg(not(feature = "sandbox"))]
        let _ = launch;
        cmd.stdin(std::process::Stdio::piped());
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        cmd.kill_on_drop(true);
        // Own process group, so wrappers (`sh run.sh`, `npx`, `uv run`) and every
        // process they start are killed together (on Windows `taskkill /T` walks the tree).
        #[cfg(unix)]
        cmd.process_group(0);
        cmd
    }

    /// Keep the last [`STDERR_TAIL_BYTES`] the new process writes to stderr,
    /// replacing the previous process's tail.
    fn collect_stderr(&self, mut stderr: tokio::process::ChildStderr) {
        if let Ok(mut tail) = self.stderr.lock() {
            tail.clear();
        }
        let sink = self.stderr.clone();
        graphrt_core::task::spawn(async move {
            let mut buf = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                if let Ok(mut tail) = sink.lock() {
                    tail.extend(buf.iter().take(n));
                    while tail.len() > STDERR_TAIL_BYTES {
                        tail.pop_front();
                    }
                }
            }
        });
    }

    /// What a crash report adds: how the process exited and its stderr tail.
    fn crash_detail(&self) -> crate::conn::CrashDetail {
        let stderr_view = self.stderr.clone();
        let status_view = self.exit_status.clone();
        Arc::new(move || {
            let status = status_view.lock().ok().and_then(|s| s.clone());
            let stderr = stderr_text(&stderr_view, CRASH_STDERR_BYTES);
            match (status, stderr.is_empty()) {
                (Some(s), true) => s,
                (Some(s), false) => format!("{s}; stderr: {stderr}"),
                (None, false) => format!("stderr: {stderr}"),
                (None, true) => String::new(),
            }
        })
    }
}

/// Put the sandbox's helper in front of `plugin`, the command that would run the plugin.
///
/// The helper is a dynamically linked program that runs before anything is
/// confined, so it gets no variable of the manifest: `LD_PRELOAD` or
/// `LD_LIBRARY_PATH` there would run the plugin's code unconfined. The plugin's
/// environment travels as data (`SANDBOX_PLUGIN_ENV`) and the helper sets it
/// after it has confined itself, right before it runs the plugin.
#[cfg(feature = "sandbox")]
fn through_helper(plugin: tokio::process::Command, launch: &Launch, program: &Path) -> tokio::process::Command {
    let std = plugin.as_std();
    let mut pairs: Vec<(String, String)> = std
        .get_envs()
        .filter_map(|(name, value)| Some((name.to_string_lossy().into_owned(), value?.to_string_lossy().into_owned())))
        .collect();
    pairs.extend(launch.env.iter().cloned());
    let mut helper = tokio::process::Command::new(&launch.program);
    helper.args(&launch.args).arg(program).args(std.get_args());
    if let Some(cwd) = std.get_current_dir() {
        helper.current_dir(cwd);
    }
    helper.env_clear();
    // `serde_json` writes a list of pairs: it cannot fail on strings.
    if let Ok(json) = serde_json::to_string(&pairs) {
        helper.env(crate::sandbox::SANDBOX_PLUGIN_ENV, json);
    }
    helper.envs(launch.helper_env.iter().map(|(name, value)| (name, value)));
    helper
}

/// Delay before the next start after `failures` consecutive failed starts or
/// crashes: none for the first start, then 200 ms doubling up to [`MAX_BACKOFF`].
pub(crate) fn restart_backoff(failures: u64) -> Option<Duration> {
    if failures == 0 {
        return None;
    }
    let exp = u32::try_from(failures.min(6)).unwrap_or(6);
    Some(Duration::from_millis(100u64.saturating_mul(1u64 << exp)).min(MAX_BACKOFF))
}

/// Wait for `child` in the background, killing its process tree when the
/// returned sender fires or is dropped, and record how it exited.
fn supervise(
    mut child: tokio::process::Child,
    pid: Option<u32>,
    exit_status: Arc<Mutex<Option<String>>>,
) -> tokio::sync::oneshot::Sender<()> {
    let (kill_tx, kill_rx) = tokio::sync::oneshot::channel::<()>();
    graphrt_core::task::spawn(async move {
        let status = tokio::select! {
            status = child.wait() => status,
            _ = kill_rx => {
                kill_tree(pid);
                let _already_exited = child.start_kill();
                child.wait().await
            }
        };
        // The main process is gone; reap anything it left in its group.
        kill_group(pid);
        if let Ok(mut slot) = exit_status.lock() {
            *slot = Some(match status {
                Ok(s) => describe_exit(&s),
                Err(e) => format!("unknown exit status ({e})"),
            });
        }
    });
    kill_tx
}

/// The `initialize` handshake. A process that dies during it failed to start.
/// `diagnose` describes the handshake request (its id) when it gets no answer in time.
async fn initialize(
    conn: &Connection,
    clock: &Arc<dyn Clock>,
    max_message_bytes: usize,
    diagnose: impl FnOnce(&str) -> Option<String>,
) -> Result<serde_json::Value, CallError> {
    let id = conn.next_id();
    let params = initialize_params(max_message_bytes);
    let call = conn.call(id.clone(), "initialize", params, None, false);
    let init =
        with_timeout_diagnosed(clock, INITIALIZE_TIMEOUT, call, || diagnose(&id)).await.map_err(|e| match e {
            CallError::Crashed(m) => CallError::Start(m),
            other => other,
        })?;
    check_initialize(&init)?;
    Ok(init)
}

/// Kill every process in the plugin's process group (Unix) with the `kill` system call itself (no `kill` executable,
/// which a distroless image does not have, and no `unsafe`). Safe after the plugin exited: the group lives on while
/// any member does. A process that left the group (`setsid`) is not reached.
fn kill_group(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid.and_then(|pid| i32::try_from(pid).ok()).and_then(rustix::process::Pid::from_raw) {
        let _group_gone_or_killed = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// Kill a still-running plugin and every process it started. Windows has no
/// process groups here, so `taskkill /T /F` walks the tree. Call it only while
/// the child is unreaped: its handle keeps the PID from being reused.
fn kill_tree(pid: Option<u32>) {
    #[cfg(windows)]
    if let Some(pid) = pid {
        run_quietly(std::process::Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]));
    }
    kill_group(pid);
}

#[cfg(windows)]
/// Runs `command` (`taskkill`) with the computer's own environment and
/// no output; its exit status does not matter.
fn run_quietly(command: &mut std::process::Command) {
    quiet_command(command, host_env_fixes());
    let _no_process_left = command.status();
}

#[cfg(any(windows, test))]
fn quiet_command(command: &mut std::process::Command, fixes: &[EnvFix]) {
    apply_env_fixes(command, fixes);
    command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
}

fn describe_exit(status: &std::process::ExitStatus) -> String {
    if let Some(code) = status.code() {
        return format!("process exited with code {code}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return format!("process killed by signal {signal}");
        }
    }
    "process exited".to_owned()
}

/// The last `max` bytes of the stderr tail, trimmed (enough to read why a
/// plugin died or hung while keeping error messages readable).
fn stderr_text(buf: &Mutex<VecDeque<u8>>, max: usize) -> String {
    let bytes: Vec<u8> = buf.lock().map(|b| b.iter().copied().collect()).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let trimmed = text.trim();
    let start = trimmed.len().saturating_sub(max);
    let start = (start..trimmed.len()).find(|i| trimmed.is_char_boundary(*i)).unwrap_or(trimmed.len());
    trimmed.get(start..).unwrap_or_default().to_owned()
}

impl Transport for ProcessTransport {
    fn next_id(&self) -> String {
        crate::conn::next_request_id()
    }

    fn call<'a>(
        &'a self,
        id: String,
        method: &'a str,
        params: serde_json::Value,
        sink: Option<NotifySink>,
        cancel_on_drop: bool,
        clock: &'a Arc<dyn Clock>,
    ) -> BoxFuture<'a, Result<serde_json::Value, CallError>> {
        Box::pin(async move {
            let (conn, _init) = self.connection(clock).await?;
            let result = conn.call(id, method, params, sink, cancel_on_drop).await;
            match &result {
                Err(CallError::Crashed(_)) => {
                    self.failures.fetch_add(1, Ordering::SeqCst);
                }
                _ => self.failures.store(0, Ordering::SeqCst),
            }
            result
        })
    }

    fn initialize<'a>(&'a self, clock: &'a Arc<dyn Clock>) -> BoxFuture<'a, Result<serde_json::Value, CallError>> {
        Box::pin(async move { self.connection(clock).await.map(|(_, init)| init) })
    }

    fn note_timeout(&self) {
        let count = self.timeouts.fetch_add(1, Ordering::SeqCst).saturating_add(1);
        if count >= MAX_CONSECUTIVE_TIMEOUTS {
            self.timeouts.store(0, Ordering::SeqCst);
            self.failures.fetch_add(1, Ordering::SeqCst);
            self.kill_current(&format!(
                "plugin `{}` stopped answering ({count} consecutive timeouts); restarting it",
                self.plugin.manifest.name
            ));
        }
    }

    fn note_answer(&self) {
        self.timeouts.store(0, Ordering::SeqCst);
    }

    #[cfg(feature = "timeout-diagnosis")]
    fn timeout_diagnosis(&self, id: &str) -> Option<String> {
        // `call` holds the connection, not the lock, while a request runs.
        let conn = self.live.try_lock().ok().and_then(|live| live.as_ref().map(|l| l.conn.clone()));
        match conn {
            Some(conn) => self.diagnosis(&conn, id),
            None => Some(format!("request `{id}` has no running plugin process (it is starting or stopping)")),
        }
    }

    fn is_warm(&self) -> bool {
        self.is_ready()
    }

    #[cfg(feature = "yank-disable")]
    fn stop<'a>(&'a self, reason: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(ProcessTransport::stop(self, reason))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(command: &std::process::Command) -> Vec<(String, Option<String>)> {
        command
            .get_envs()
            .map(|(name, value)| {
                (name.to_string_lossy().into_owned(), value.map(|value| value.to_string_lossy().into_owned()))
            })
            .collect()
    }

    fn transport(inherit_env: bool) -> ProcessTransport {
        let manifest = crate::PluginManifest::from_yaml(&format!(
            "name: acme\nruntime: process\ncommand: node\nargs: [p.mjs]\ninherit_env: {inherit_env}\nenv: {{FOO: bar}}\n"
        ))
        .unwrap();
        let crate::manifest::Runtime::Process(runtime) = manifest.runtime.clone() else { panic!("process runtime") };
        ProcessTransport::new(LoadedManifest { manifest, dir: PathBuf::from(".") }, runtime)
    }

    /// The ids one process sees: the `initialize` handshake takes the
    /// connection's ids, every later request the transport's.
    fn handshake_and_request_ids(transport: &ProcessTransport) -> (Vec<String>, Vec<String>) {
        let (client, _server) = tokio::io::duplex(1024);
        let (r, w) = tokio::io::split(client);
        let conn = Connection::new(r, w, 1 << 20);
        let handshake = (0..3).map(|_| conn.next_id()).collect();
        let requests = (0..3).map(|_| transport.next_id()).collect();
        (handshake, requests)
    }

    #[tokio::test]
    async fn the_handshake_and_the_first_request_never_share_an_id() {
        let (handshake, requests) = handshake_and_request_ids(&transport(false));
        assert!(handshake.iter().all(|id| !requests.contains(id)), "handshake {handshake:?}, requests {requests:?}");
    }

    #[tokio::test]
    async fn a_restarted_process_gets_ids_the_old_one_never_saw() {
        let transport = transport(false);
        let (first_handshake, first_requests) = handshake_and_request_ids(&transport);
        let (restarted_handshake, restarted_requests) = handshake_and_request_ids(&transport);
        let first: Vec<&String> = first_handshake.iter().chain(&first_requests).collect();
        let restarted: Vec<&String> = restarted_handshake.iter().chain(&restarted_requests).collect();
        assert!(first.iter().all(|id| !restarted.contains(id)), "first {first:?}, restarted {restarted:?}");
    }

    /// What an AppImage's `AppRun` leaves for the plugin (see `graphrt_core::child_env`).
    fn appimage_fixes() -> Vec<EnvFix> {
        vec![EnvFix::Remove("LD_LIBRARY_PATH".into()), EnvFix::Set("PATH".into(), "/usr/bin".into())]
    }

    #[test]
    fn an_inheriting_plugin_gets_the_host_env_without_the_appimage() {
        let command = transport(true).command_with(Path::new("node"), None, &appimage_fixes());
        let env = env_of(command.as_std());
        assert!(env.contains(&("LD_LIBRARY_PATH".into(), None)), "{env:?}");
        assert!(env.contains(&("PATH".into(), Some("/usr/bin".into()))), "{env:?}");
        assert!(env.contains(&("FOO".into(), Some("bar".into()))), "the manifest's own env still applies");
    }

    #[test]
    fn a_minimal_plugin_gets_the_fixed_path() {
        let command = transport(false).command_with(Path::new("node"), None, &appimage_fixes());
        let env = env_of(command.as_std());
        assert!(env.contains(&("PATH".into(), Some("/usr/bin".into()))), "{env:?}");
        assert!(env.iter().all(|(name, _)| name != "LD_LIBRARY_PATH"), "{env:?}");
    }

    #[test]
    fn kill_runs_with_the_host_env_without_the_appimage() {
        let mut command = std::process::Command::new("kill");
        quiet_command(&mut command, &appimage_fixes());
        assert_eq!(env_of(&command), [("LD_LIBRARY_PATH".into(), None), ("PATH".into(), Some("/usr/bin".into()))]);
    }

    fn testkit() -> ProcessTransport {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("testkit");
        let plugin = LoadedManifest::from_dir(&dir).unwrap();
        let crate::manifest::Runtime::Process(runtime) = plugin.manifest.runtime.clone() else {
            panic!("process runtime")
        };
        ProcessTransport::new(plugin, runtime)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_while_the_connection_lock_is_busy_still_stops_the_process() {
        let transport = Arc::new(testkit());
        let clock = graphrt_core::node::default_clock();
        transport.started(&clock).await.unwrap();
        assert!(transport.is_ready());

        // The lock is busy at the moment of the stop (an `is_ready` check, a request starting).
        let busy = transport.live.lock().await;
        let stopping = tokio::spawn({
            let transport = Arc::clone(&transport);
            async move { transport.stop("plugin pool idle").await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!stopping.is_finished(), "the stop waits for the lock");
        drop(busy);
        tokio::time::timeout(Duration::from_secs(10), stopping).await.unwrap().unwrap();
        assert!(!transport.is_ready(), "the process is stopped without another request");
    }

    #[test]
    fn restart_backoff_doubles_up_to_the_cap() {
        let delays: Vec<Option<u128>> =
            [0, 1, 2, 5, 6, 60].iter().map(|f| restart_backoff(*f).map(|d| d.as_millis())).collect();
        assert_eq!(delays, [None, Some(200), Some(400), Some(3200), Some(5000), Some(5000)]);
    }
}
