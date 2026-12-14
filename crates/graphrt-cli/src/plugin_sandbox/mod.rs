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
mod display;
#[cfg(target_os = "linux")]
mod isolate;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod plan;
#[cfg(target_os = "linux")]
mod proxy;

use std::ffi::OsString;
use std::path::PathBuf;

use futures::future::BoxFuture;
use graphrt_core::plugin_sandbox::{SandboxLevel, SandboxMode};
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
    // Only the Linux sandbox has tiers to choose between.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    mode: SandboxMode,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    level: SandboxLevel,
}

/// How the network of a plugin that declares `domains` is confined on this machine.
#[cfg(target_os = "linux")]
#[derive(Debug)]
enum Tier {
    /// In a network namespace (bubblewrap): the proxy is the only way out, whatever the plugin does.
    Isolated(&'static isolate::Bwrap),
    /// Landlock's port rule: keeps an honest plugin to its hosts. `why` is what stopped the better level when it
    /// was wanted and did not work (bubblewrap installed, user namespaces off).
    Guard { why: Option<String> },
    /// Needed and not there (`enforce` without bubblewrap): the reason, with how to fix it.
    Missing(String),
}

impl ProcessSandbox {
    /// A sandbox whose helper is this executable (the `graphrt` binary).
    ///
    /// @throws std::io::Error - The path of this executable is not known.
    pub fn new() -> std::io::Result<Self> {
        std::env::current_exe().map(Self::with_helper)
    }

    /// A sandbox whose helper is `helper`, an executable that runs
    /// [`run_helper`] first thing in `main` (for tests and embedders).
    pub fn with_helper(helper: impl Into<PathBuf>) -> Self {
        Self { helper: helper.into(), mode: SandboxMode::Warn, level: SandboxLevel::Auto }
    }

    /// The same sandbox for a host in `mode` that settles for `level`: `enforce` with the `auto` level refuses a
    /// plugin with `domains` on a machine that cannot isolate its network, instead of guarding it.
    #[must_use]
    pub fn with_policy(mut self, mode: SandboxMode, level: SandboxLevel) -> Self {
        self.mode = mode;
        self.level = level;
        self
    }

    #[cfg(target_os = "linux")]
    fn tier(&self) -> Tier {
        if self.level == SandboxLevel::Guard {
            return Tier::Guard { why: None };
        }
        match isolate::detect() {
            Ok(bwrap) => Tier::Isolated(bwrap),
            Err(why) if self.mode == SandboxMode::Enforce => Tier::Missing(why.clone()),
            Err(why) => Tier::Guard { why: Some(why.clone()) },
        }
    }
}

impl PluginSandbox for ProcessSandbox {
    fn check(&self, permissions: &Permissions) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            let support = linux::Support::detect();
            if permissions.display {
                self.display_check(&support)?;
            }
            if permissions.domains.is_empty() {
                return support.files();
            }
            match self.tier() {
                // The namespace is the boundary: the kernel's port rule is not needed for it.
                Tier::Isolated(_) => support.files(),
                Tier::Guard { .. } => support.proxy(),
                Tier::Missing(why) => Err(why),
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = permissions;
            Err(match std::env::consts::OS {
                "macos" => "graphrt has no plugin sandbox on macOS yet (there is no Landlock, and `sandbox-exec` is \
                            deprecated and not wired in): run the plugin on Linux, in a Linux container or virtual \
                            machine, or use `--plugin-sandbox warn`"
                    .to_owned(),
                "windows" => {
                    "graphrt has no plugin sandbox on Windows yet (AppContainer and job objects are not wired \
                              in): run the plugin on Linux, in a Linux container or virtual machine, or use \
                              `--plugin-sandbox warn`"
                        .to_owned()
                }
                other => format!("graphrt has no plugin sandbox on {other}: only Linux has one so far"),
            })
        }
    }

    fn limits(&self, permissions: &Permissions) -> Vec<String> {
        let mut limits = Vec::new();
        #[cfg(target_os = "linux")]
        let (isolated, why_not) = match self.tier() {
            Tier::Isolated(_) => (true, None),
            Tier::Guard { why } => (false, why),
            Tier::Missing(why) => (false, Some(why)),
        };
        #[cfg(not(target_os = "linux"))]
        let (isolated, why_not): (bool, Option<String>) = (false, None);
        if !permissions.domains.is_empty() && !isolated {
            let advice = why_not.unwrap_or_else(|| {
                "install bubblewrap (`bwrap`) to run the plugin in a network namespace, where the proxy is its only way out"
                    .to_owned()
            });
            limits.push(format!(
                "`domains` keeps an honest plugin to its hosts, it does not stop a hostile one: Landlock limits \
                 connections to the proxy's port, not to its address. The network namespace was not used: {advice}"
            ));
        }
        #[cfg(target_os = "linux")]
        if permissions.domains.iter().any(|d| proxy::names_a_local_address(d)) {
            limits.push("`domains` names this machine or an IP address, so private addresses are reachable".to_owned());
        }
        #[cfg(target_os = "linux")]
        if permissions.display {
            limits.extend(display_limits(self, permissions));
        }
        // The folders the person's own variables name, as they are on this machine: what is granted, not `${X_DIR}`.
        if let Some(fs) = &permissions.fs {
            for (access, paths) in [("read", &fs.read), ("read and write", &fs.write)] {
                for path in paths {
                    if let Ok(Some(name)) = graphrt_plugin::fs_path_variable(path)
                        && let Ok(value) = std::env::var(name)
                    {
                        limits.push(format!(
                            "may {access} `{value}` (the folder `${{{name}}}` names in your environment)"
                        ));
                    }
                }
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

/// Whether a plugin that declares `display` can connect to the abstract Unix sockets of the host (D-Bus has one, so
/// has X11, some desktops have more). Landlock's scope closes them from version 6, but a plugin with `display` keeps
/// them open unless it is in a network namespace of its own: X11 clients try the server's abstract socket first and
/// give up on any refusal but "not there". A namespace is there when bubblewrap works and the plugin has no network
/// at all (`display_namespace`), or has `domains` and is run in the isolated tier (the forwarder's namespace).
/// `landlock` is the kernel's Landlock version, `bwrap` whether bubblewrap works here, `isolated` whether the plugin's
/// `domains` are confined by a namespace.
#[cfg(target_os = "linux")]
fn display_leaves_abstract_sockets_open(permissions: &Permissions, landlock: u8, bwrap: bool, isolated: bool) -> bool {
    if !permissions.display {
        return false;
    }
    if landlock < linux::SCOPE_SOCKET_ABI {
        return true;
    }
    let in_namespace = if permissions.domains.is_empty() { bwrap && !permissions.network } else { isolated };
    !in_namespace
}

/// What `permissions.display` costs on this machine, for the warnings next to the plugin.
#[cfg(target_os = "linux")]
fn display_limits(sandbox: &ProcessSandbox, permissions: &Permissions) -> Vec<String> {
    let host = display::resolve(&|name| std::env::var(name).ok(), &|path| path.exists());
    let mut limits = vec![
        "`display` lets the plugin use the display server of your session: it can see every window of that server and \
         send keys and clicks to them, which no sandbox can prevent. Set `DISPLAY` to a dedicated server (Xvfb, \
         Xephyr) to keep that to what runs in it"
            .to_owned(),
    ];
    let landlock = linux::Support::detect().landlock;
    if landlock < linux::UNIX_SOCKET_ABI {
        limits.push(format!(
            "this kernel cannot say which Unix sockets a plugin may connect to (Landlock {landlock}, it takes {}), so \
             with `display` the plugin can also reach other sockets it can open, such as the ones of Docker, D-Bus or \
             ssh-agent",
            linux::UNIX_SOCKET_ABI
        ));
    }
    let bwrap = isolate::detect().is_ok();
    let isolated = matches!(sandbox.tier(), Tier::Isolated(_));
    if display_leaves_abstract_sockets_open(permissions, landlock, bwrap, isolated) {
        limits.push(
            "`display` leaves the abstract Unix sockets of this machine open to the plugin here (it is not in a network \
             namespace of its own), so it can connect to the ones of the D-Bus bus or of any service that listens on \
             one. A plugin without `network`, run with bubblewrap installed, does not have this"
                .to_owned(),
        );
    }
    if !bwrap {
        limits.push(
            "bubblewrap (`bwrap`) is not installed or does not work here: without it the programs the plugin starts \
             (a browser's renderers) cannot read their own `/proc` entry, and a browser may not start. Install \
             bubblewrap, see docs/plugin-sandbox.md"
                .to_owned(),
        );
    }
    limits.extend(host.notes);
    limits
}

impl ProcessSandbox {
    /// Whether this host may run a plugin that declares `display` on a kernel with `support`. Without Landlock 9 a
    /// plugin that may use one Unix socket may use all of them, so `enforce` (which promises a boundary) refuses unless
    /// the operator accepts a guard with `--plugin-sandbox-level guard`; `warn` runs it and says so.
    #[cfg(target_os = "linux")]
    fn display_check(&self, support: &linux::Support) -> Result<(), String> {
        if support.landlock >= linux::UNIX_SOCKET_ABI
            || self.mode != SandboxMode::Enforce
            || self.level == SandboxLevel::Guard
        {
            return Ok(());
        }
        Err(format!(
            "`permissions.display` needs Landlock {} to allow the display's socket and no other (this kernel has {}): \
             without it the plugin could also connect to the sockets of Docker, D-Bus or ssh-agent. \
             `--plugin-sandbox-level guard` accepts that, with `enforce`",
            linux::UNIX_SOCKET_ABI,
            support.landlock
        ))
    }

    /// Put a plugin that declares `display` and no `domains` in a pid namespace (bubblewrap, the network stays the
    /// host's, closed by seccomp as before), and in a network namespace too when it has no network at all (`closed`):
    /// the host's abstract sockets are not there then. `None`: not put in a namespace, `Some(netns)` when it is.
    #[cfg(target_os = "linux")]
    fn display_namespace(
        &self,
        request: &SandboxRequest<'_>,
        closed: bool,
        program: &mut PathBuf,
        program_args: &mut Vec<OsString>,
    ) -> Option<bool> {
        if !request.permissions.display || !request.permissions.domains.is_empty() {
            return None;
        }
        let Ok(bwrap) = isolate::detect() else { return None };
        let mut args = bwrap.args_for(closed);
        args.push(self.helper.clone().into_os_string());
        args.append(program_args);
        *program_args = args;
        *program = bwrap.program().to_path_buf();
        Some(closed)
    }

    #[cfg(target_os = "linux")]
    async fn launch_confined(&self, request: &SandboxRequest<'_>) -> Result<SandboxLaunch, String> {
        let scratch =
            Scratch::create(request.plugin).map_err(|e| format!("cannot create its scratch directory: {e}"))?;
        let mut env: Vec<(String, String)> = Vec::new();
        let mut helper_env: Vec<(String, String)> = Vec::new();
        let mut program = self.helper.clone();
        let mut program_args: Vec<OsString> = vec![OsString::from(HELPER_ARG)];
        let mut forward = None;
        let net = match plan::wanted_net(request.permissions) {
            Net::Proxy { .. } => {
                let proxy_url;
                let port;
                match self.tier() {
                    Tier::Isolated(bwrap) => {
                        // The proxy listens on a Unix socket in a directory the plugin cannot reach, and a
                        // forwarder inside the plugin's network namespace carries its 127.0.0.1 port there.
                        let dir = Scratch::create_short("proxy")
                            .map_err(|e| format!("cannot create a directory for its proxy: {e}"))?;
                        let socket = dir.path().join("p.sock");
                        let proxy =
                            proxy::Proxy::start_unix(request.plugin, request.permissions.domains.clone(), &socket)
                                .map_err(|e| format!("cannot start its network proxy: {e}"))?;
                        dir.keep(proxy);
                        scratch.keep(dir);
                        port = isolate::FORWARD_PORT;
                        proxy_url = format!("http://127.0.0.1:{port}");
                        let mut args = bwrap.args();
                        args.push(self.helper.clone().into_os_string());
                        args.append(&mut program_args);
                        program_args = args;
                        program = bwrap.program().to_path_buf();
                        forward = Some(plan::Forward { socket });
                    }
                    Tier::Missing(why) => return Err(why),
                    Tier::Guard { .. } => {
                        let proxy = proxy::Proxy::start(request.plugin, request.permissions.domains.clone())
                            .await
                            .map_err(|e| format!("cannot start its network proxy: {e}"))?;
                        port = proxy.port();
                        proxy_url = format!("http://127.0.0.1:{port}");
                        scratch.keep(proxy);
                    }
                }
                for name in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
                    env.push((name.to_owned(), proxy_url.clone()));
                }
                // Nothing bypasses the proxy; Node reads these variables only when asked.
                env.push(("NO_PROXY".to_owned(), String::new()));
                env.push(("no_proxy".to_owned(), String::new()));
                env.push(("NODE_USE_ENV_PROXY".to_owned(), "1".to_owned()));
                Net::Proxy { port }
            }
            other => other,
        };
        // A plugin that opens windows starts programs of its own (a browser starts its renderers), and a program that
        // is not the plugin cannot read its own `/proc/<pid>` under the rules (they name the plugin's pid). In a pid
        // namespace of its own `/proc` shows nothing of the host, so the whole of it can be read.
        let display_ns = self.display_namespace(request, matches!(net, Net::Closed), &mut program, &mut program_args);
        let own_proc = forward.is_some() || display_ns.is_some();
        let mut plan = plan::build(request, scratch.path(), net, std::env::var_os("PATH").as_deref(), &|name| {
            std::env::var(name).ok()
        })?;
        if own_proc {
            plan.read.push(PathBuf::from("/proc"));
        }
        plan.netns = forward.is_some() || display_ns == Some(true);
        plan.forward = forward;
        let plan_json = serde_json::to_string(&plan).map_err(|e| format!("cannot write its sandbox plan: {e}"))?;
        // Only the helper sees the plan: it is removed before the plugin runs.
        helper_env.push((PLAN_ENV.to_owned(), plan_json));
        if request.permissions.display {
            let host = display::resolve(&|name| std::env::var(name).ok(), &|path| path.exists());
            for note in &host.notes {
                eprintln!("graphrt sandbox: {}: {note}", request.plugin);
            }
            env.extend(host.env);
        }
        let tmp = scratch.path().display().to_string();
        for name in ["TMPDIR", "TMP", "TEMP"] {
            env.push((name.to_owned(), tmp.clone()));
        }
        // The plugin directory is read only: Python would only fail to write its caches.
        env.push(("PYTHONDONTWRITEBYTECODE".to_owned(), "1".to_owned()));
        Ok(SandboxLaunch { program, args: program_args, env, helper_env, guard: Box::new(scratch) })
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
    /// Where the lock is: next to the directory, never inside it (the plugin writes in the directory).
    lock_path: PathBuf,
    _lock: std::fs::File,
}

/// Remove the scratch and proxy directories (`graphrt-sandbox-*`) in `base` that a process left when it was killed:
/// the ones that belong to this user, are real directories, and whose lock file (`<directory>.lock`) nobody holds any
/// more. A live process (of this machine or another container that shares the folder) holds its lock, so its directory
/// stays. Once per folder and run.
///
/// Nothing here can wait for a plugin: what a plugin may have put in place of a lock (a FIFO, a link) is not opened
/// as a file to wait on. The lock is opened without blocking and without following a link, and only a regular file of
/// this user counts.
#[cfg(target_os = "linux")]
fn sweep_stale(base: &std::path::Path) {
    static SWEPT: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
    let Ok(mut swept) = SWEPT.lock() else { return };
    if swept.iter().any(|done| done == base) {
        return;
    }
    swept.push(base.to_path_buf());
    drop(swept);
    let Ok(entries) = std::fs::read_dir(base) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("graphrt-sandbox-") {
            continue;
        }
        let path = entry.path();
        if let Some(directory) = name.strip_suffix(".lock") {
            // A lock whose directory is gone (the process ended between the two removals).
            let directory = base.join(directory);
            if matches!(std::fs::symlink_metadata(&directory), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
                && unheld_lock(&path)
            {
                let _removed = std::fs::remove_file(&path);
            }
            continue;
        }
        // `symlink_metadata`: a link is never followed, and what is not a directory of ours is not ours to remove.
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if !meta.is_dir() || !is_mine(&meta) {
            continue;
        }
        let lock_path = base.join(format!("{name}.lock"));
        if !unheld_lock(&lock_path) {
            continue;
        }
        match std::fs::remove_dir_all(&path) {
            Ok(()) => {
                let _removed = std::fs::remove_file(&lock_path);
            }
            Err(e) => eprintln!("graphrt: cannot remove the left over sandbox directory `{}`: {e}", path.display()),
        }
    }
}

/// Whether `meta` is of a file of the user that runs this process.
#[cfg(target_os = "linux")]
fn is_mine(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").is_ok_and(|me| me.uid() == meta.uid())
}

/// Whether `path` is a lock file of this user that no process holds. Opened without blocking (a FIFO would wait for a
/// writer) and without following a link; anything but a regular file is not a lock, and so not unheld.
#[cfg(target_os = "linux")]
fn unheld_lock(path: &std::path::Path) -> bool {
    use std::os::unix::fs::OpenOptionsExt;
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_NOCTTY)
        .open(path)
    else {
        return false;
    };
    let Ok(meta) = file.metadata() else { return false };
    meta.is_file() && is_mine(&meta) && file.try_lock().is_ok()
}

#[cfg(target_os = "linux")]
impl Scratch {
    /// Like [`Self::create`], in a place whose path is short enough for a Unix socket (108 bytes): the temp
    /// directory, or `/tmp` when a long `TMPDIR` would make `<dir>/p.sock` too long.
    fn create_short(label: &str) -> std::io::Result<Self> {
        let mut scratch = Self::create_in(&std::env::temp_dir(), label)?;
        if scratch.path.join("p.sock").as_os_str().len() >= 100 {
            // Remove the one made in the long place (Drop does it) and make another in `/tmp`.
            drop(scratch);
            scratch = Self::create_in(std::path::Path::new("/tmp"), label)?;
        }
        Ok(scratch)
    }

    fn create(label: &str) -> std::io::Result<Self> {
        Self::create_in(&std::env::temp_dir(), label)
    }

    fn create_in(base: &std::path::Path, label: &str) -> std::io::Result<Self> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        sweep_stale(base);
        // The lock first, held from the moment it exists: a directory that can be seen has its lock held, so a
        // sweep never takes a directory that is being made for one. It is a file next to the directory and not in it,
        // because the plugin writes in the directory and could put anything there. A name that is taken (a file put
        // there on purpose, a leftover) is skipped.
        let mut last = None;
        for _ in 0..100 {
            let name =
                format!("graphrt-sandbox-{}-{label}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            let (path, lock_path) = (base.join(&name), base.join(format!("{name}.lock")));
            let lock = match std::fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&lock_path) {
                Ok(lock) => lock,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    last = Some(e);
                    continue;
                }
                Err(e) => return Err(e),
            };
            // Held while this process lives (the kernel drops it when the process ends, killed or not).
            lock.lock()?;
            // Fails when the name exists, so nobody else's directory is used.
            if let Err(e) = std::fs::DirBuilder::new().mode(0o700).create(&path) {
                let _unlocked = std::fs::remove_file(&lock_path);
                return Err(e);
            }
            return Ok(Self { path, kept: std::sync::Mutex::new(Vec::new()), lock_path, _lock: lock });
        }
        Err(last.unwrap_or_else(|| std::io::Error::other("no free sandbox directory name")))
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
        // The lock goes after the directory: a sweep that sees the lock held leaves the directory alone.
        if let Err(e) = std::fs::remove_file(&self.lock_path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("graphrt: cannot remove the sandbox lock `{}`: {e}", self.lock_path.display());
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
    let first = args.next();
    #[cfg(target_os = "linux")]
    if first.as_deref() == Some(std::ffi::OsStr::new(isolate::FORWARD_ARG)) {
        let socket = args.next().map(PathBuf::from).unwrap_or_default();
        return Some(match isolate::run_forwarder(&socket) {
            Ok(never) => match never {},
            Err(message) => {
                eprintln!("graphrt sandbox: network forwarder: {message}");
                126
            }
        });
    }
    if first.as_deref() != Some(std::ffi::OsStr::new(HELPER_ARG)) {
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
    // Inside a network namespace the way out is made first, while the helper may still start programs.
    if let Some(forward) = &plan.forward {
        isolate::start_forwarder(&forward.socket)?;
    }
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn support(landlock: u8) -> linux::Support {
        linux::Support { landlock, seccomp: true }
    }

    fn sandbox(mode: SandboxMode, level: SandboxLevel) -> ProcessSandbox {
        ProcessSandbox::with_helper("/nonexistent/graphrt").with_policy(mode, level)
    }

    fn display(domains: &[&str], network: bool) -> Permissions {
        Permissions {
            display: true,
            network,
            domains: domains.iter().map(|d| (*d).to_owned()).collect(),
            ..Permissions::default()
        }
    }

    #[test]
    fn enforce_refuses_a_display_on_a_kernel_that_cannot_pin_the_socket() {
        // Landlock 6 has the scopes and not the right to connect to one socket by path: the same on every kernel.
        let enforce = sandbox(SandboxMode::Enforce, SandboxLevel::Auto);
        for landlock in [0, 1, 4, 6, 8] {
            let error = enforce.display_check(&support(landlock)).unwrap_err();
            assert!(error.contains("needs Landlock 9"), "{landlock}: {error}");
            assert!(error.contains(&format!("this kernel has {landlock}")), "{landlock}: {error}");
            assert!(error.contains("--plugin-sandbox-level guard"), "{landlock}: {error}");
        }
        assert!(enforce.display_check(&support(9)).is_ok());
    }

    #[test]
    fn warn_and_the_guard_level_accept_a_display_on_an_older_kernel() {
        assert!(sandbox(SandboxMode::Warn, SandboxLevel::Auto).display_check(&support(6)).is_ok());
        assert!(sandbox(SandboxMode::Enforce, SandboxLevel::Guard).display_check(&support(6)).is_ok());
        assert!(sandbox(SandboxMode::Warn, SandboxLevel::Guard).display_check(&support(0)).is_ok());
    }

    #[test]
    fn abstract_sockets_are_closed_only_inside_a_network_namespace() {
        let open = display_leaves_abstract_sockets_open;
        // No network at all, bubblewrap works: the plugin is in a namespace of its own.
        assert!(!open(&display(&[], false), 9, true, true));
        assert!(!open(&display(&[], false), 6, true, false), "the isolated tier is for `domains` only");
        // The same plugin without bubblewrap, or with a network of the host's: the host's sockets are reachable.
        assert!(open(&display(&[], false), 9, false, false));
        assert!(open(&display(&[], true), 9, true, true));
        assert!(open(&display(&[], true), 6, true, false));
        // With `domains` the namespace is the isolated tier's, and the guard tier has none.
        assert!(!open(&display(&["a.example.com"], false), 9, true, true));
        assert!(open(&display(&["a.example.com"], false), 9, true, false), "guard level, bubblewrap not used");
        assert!(open(&display(&["a.example.com"], false), 9, false, false));
        // A kernel older than Landlock 6 has no scope to close them with, namespace or not.
        assert!(open(&display(&[], false), 5, true, true));
        // Without `display` the question does not arise: nothing is opened for the plugin.
        assert!(!open(&Permissions::default(), 9, false, false));
    }

    #[test]
    fn the_listing_warns_when_a_display_keeps_the_hosts_abstract_sockets_open() {
        let sandbox = sandbox(SandboxMode::Warn, SandboxLevel::Guard);
        // The guard level never uses a namespace for `domains`, so this plugin's abstract sockets are open on any host.
        let limits = sandbox.limits(&display(&["a.example.com"], false));
        assert!(limits.iter().any(|limit| limit.contains("abstract Unix sockets")), "{limits:?}");
        // A plugin that has the host's network is open on any host, with or without bubblewrap.
        let limits = sandbox.limits(&display(&[], true));
        assert!(limits.iter().any(|limit| limit.contains("abstract Unix sockets")), "{limits:?}");
        // A plugin that does not declare `display` has nothing to say about them.
        let limits = sandbox.limits(&Permissions::default());
        assert!(!limits.iter().any(|limit| limit.contains("abstract Unix sockets")), "{limits:?}");
    }
}
