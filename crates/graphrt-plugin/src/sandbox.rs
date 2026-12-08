//! Sandboxing of process plugins.
//!
//! A process plugin runs as the host user, so without a sandbox it can read
//! `~/.ssh`, call any server and start any program no matter what its manifest
//! says. A manifest can instead *declare* what it needs (`permissions.domains`,
//! `fs` and `exec`, see [`crate::Permissions::declares_sandbox`]) and a host
//! that has a [`PluginSandbox`] enforces it when it starts the process.
//!
//! This crate only decides *whether* a plugin is sandboxed ([`SandboxMode`])
//! and hands the process start over to the backend, which stays out of the
//! library so that it keeps `forbid(unsafe_code)` and costs nothing in builds
//! that leave it out. The graphrt CLI's backend is in `graphrt-cli`
//! (`plugin-sandbox` feature, Linux: Landlock and seccomp).

use std::any::Any;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::future::BoxFuture;

use graphrt_core::plugin_sandbox::SandboxMode;

use crate::manifest::Permissions;

/// The variable that carries the plugin's own environment (a JSON list of name and value pairs) to
/// the helper, which sets it after it has confined itself. The helper itself starts with an empty
/// environment, so nothing of the manifest runs inside it before the confinement.
pub const SANDBOX_PLUGIN_ENV: &str = "GRAPHRT_PLUGIN_SANDBOX_ENV";

/// What a backend needs to confine one process start.
#[derive(Debug)]
pub struct SandboxRequest<'a> {
    /// The plugin's name.
    pub plugin: &'a str,
    /// The plugin directory.
    pub dir: &'a Path,
    /// The working directory of the process.
    pub cwd: &'a Path,
    /// The program that will run (an interpreter for a script plugin).
    pub program: &'a Path,
    /// The arguments after the program.
    pub args: &'a [String],
    /// The declarations of the manifest.
    pub permissions: &'a Permissions,
    /// The directory where the host exchanges files with the plugin
    /// (`permissions.files`), which exists. `None` without file access.
    pub files_dir: Option<PathBuf>,
    /// Whether the plugin may write in `files_dir` (`files: [write]`).
    pub files_write: bool,
}

/// How to start the confined process, and what must stay alive while it runs.
pub struct SandboxLaunch {
    /// The program to start instead of the plugin's own (a helper that confines
    /// itself and then runs the plugin).
    pub program: PathBuf,
    /// Arguments of `program`, before the plugin's own program and arguments.
    pub args: Vec<OsString>,
    /// Environment the plugin needs besides its own (proxy settings, a private
    /// temp directory). Set on the plugin, after its manifest's.
    pub env: Vec<(String, String)>,
    /// Environment of the helper only, never seen by the plugin (the confinement plan).
    pub helper_env: Vec<(String, String)>,
    /// Dropped when the process ends: a proxy, a scratch directory.
    pub guard: Box<dyn Any + Send + Sync>,
}

impl fmt::Debug for SandboxLaunch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SandboxLaunch")
            .field("program", &self.program)
            .field("args", &self.args)
            .finish_non_exhaustive()
    }
}

/// Confines the processes of plugins.
pub trait PluginSandbox: Send + Sync + fmt::Debug {
    /// Whether this host can enforce `permissions`. `Err` says why not, for
    /// the warning or the refusal: a missing kernel feature, an operating
    /// system without a backend.
    ///
    /// @throws String - The host cannot enforce these permissions.
    fn check(&self, permissions: &Permissions) -> Result<(), String>;

    /// What the confinement of `permissions` does not give, shown next to the plugin so
    /// that "confined" is not read as "safe against a hostile plugin".
    fn limits(&self, _permissions: &Permissions) -> Vec<String> {
        Vec::new()
    }

    /// Prepare one process start.
    ///
    /// @throws String - The sandbox could not be set up; the plugin does not start.
    fn launch<'a>(&'a self, request: &'a SandboxRequest<'a>) -> BoxFuture<'a, Result<SandboxLaunch, String>>;
}

/// The backend a process plugin is started with.
#[derive(Clone)]
pub struct SandboxSetup {
    backend: Arc<dyn PluginSandbox>,
}

impl SandboxSetup {
    pub(crate) fn new(backend: Arc<dyn PluginSandbox>) -> Self {
        Self { backend }
    }

    #[cfg_attr(not(feature = "process"), allow(dead_code))]
    pub(crate) fn backend(&self) -> &dyn PluginSandbox {
        self.backend.as_ref()
    }
}

impl fmt::Debug for SandboxSetup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SandboxSetup").field(&self.backend).finish()
    }
}

impl PartialEq for SandboxSetup {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.backend, &other.backend)
    }
}

/// The outcome of applying a [`SandboxMode`] to one plugin when it loads.
#[derive(Debug)]
pub(crate) enum SandboxDecision {
    /// Start it unconfined, with this warning if any.
    Unconfined(Option<String>),
    /// Start it through the backend, with what the confinement does not cover.
    Confined(Vec<String>),
    /// Do not load it.
    Refuse(String),
}

/// Decide how `plugin`'s process is started under `mode`.
///
/// `backend` is the host's backend: `None` when it has none, and then a
/// declaration cannot be enforced.
pub(crate) fn decide(
    mode: SandboxMode,
    backend: Option<&dyn PluginSandbox>,
    plugin: &str,
    permissions: &Permissions,
) -> SandboxDecision {
    if mode == SandboxMode::Off {
        return SandboxDecision::Unconfined(None);
    }
    if !permissions.declares_sandbox() {
        // A host that cannot sandbox anything has nothing to advise a plugin author about.
        if backend.is_none() && mode == SandboxMode::Warn {
            return SandboxDecision::Unconfined(None);
        }
        return match mode {
            SandboxMode::Enforce => SandboxDecision::Refuse(format!(
                "plugin `{plugin}` declares no `permissions.domains`, `fs` or `exec`, and this host only runs sandboxed \
                 plugins (--plugin-sandbox enforce). Ask the plugin's author to declare what it needs"
            )),
            _ => SandboxDecision::Unconfined(Some(format!(
                "plugin `{plugin}` declares no `permissions.domains`, `fs` or `exec`: it runs with every access of \
                 your user. A host started with --plugin-sandbox enforce refuses it"
            ))),
        };
    }
    let verdict = match backend {
        Some(backend) => backend.check(permissions),
        None => Err("this build of graphrt has no plugin sandbox".to_owned()),
    };
    match (verdict, mode) {
        (Ok(()), _) => SandboxDecision::Confined(backend.map(|b| b.limits(permissions)).unwrap_or_default()),
        (Err(why), SandboxMode::Enforce) => SandboxDecision::Refuse(format!(
            "plugin `{plugin}` declares permissions that this host cannot enforce ({why}), and --plugin-sandbox \
             enforce does not run it without"
        )),
        (Err(why), _) => SandboxDecision::Unconfined(Some(format!(
            "plugin `{plugin}` declares permissions that this host cannot enforce ({why}): they are NOT enforced and \
             it runs with every access of your user"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{ExecPermission, FsPermissions};

    #[derive(Debug)]
    struct Backend(Result<(), String>);

    impl PluginSandbox for Backend {
        fn check(&self, _permissions: &Permissions) -> Result<(), String> {
            self.0.clone()
        }

        fn launch<'a>(&'a self, _request: &'a SandboxRequest<'a>) -> BoxFuture<'a, Result<SandboxLaunch, String>> {
            Box::pin(async { Err("not used".to_owned()) })
        }
    }

    fn declared() -> Permissions {
        Permissions { exec: Some(ExecPermission::Any(false)), ..Permissions::default() }
    }

    #[test]
    fn declarations_are_domains_fs_or_exec_and_nothing_else() {
        assert!(!Permissions::default().declares_sandbox());
        assert!(
            !Permissions { network: true, env: vec!["K".into()], secrets: true, ..Permissions::default() }
                .declares_sandbox()
        );
        assert!(Permissions { domains: vec!["a.com".into()], ..Permissions::default() }.declares_sandbox());
        assert!(Permissions { fs: Some(FsPermissions::default()), ..Permissions::default() }.declares_sandbox());
        assert!(declared().declares_sandbox());
    }

    #[test]
    fn off_changes_nothing_and_says_nothing() {
        let backend = Backend(Ok(()));
        for permissions in [Permissions::default(), declared()] {
            assert!(matches!(
                decide(SandboxMode::Off, Some(&backend), "p", &permissions),
                SandboxDecision::Unconfined(None)
            ));
        }
    }

    #[test]
    fn warn_confines_a_declaration_and_warns_about_a_legacy_plugin() {
        let backend = Backend(Ok(()));
        assert!(matches!(decide(SandboxMode::Warn, Some(&backend), "p", &declared()), SandboxDecision::Confined(_)));
        let SandboxDecision::Unconfined(Some(warning)) =
            decide(SandboxMode::Warn, Some(&backend), "p", &Permissions::default())
        else {
            panic!("expected a warning");
        };
        assert!(warning.contains("declares no"), "{warning}");
    }

    #[test]
    fn warn_says_when_a_declaration_cannot_be_enforced() {
        let backend = Backend(Err("no landlock".into()));
        for backend in [Some(&backend as &dyn PluginSandbox), None] {
            let SandboxDecision::Unconfined(Some(warning)) = decide(SandboxMode::Warn, backend, "p", &declared())
            else {
                panic!("expected a warning");
            };
            assert!(warning.contains("NOT enforced"), "{warning}");
        }
    }

    #[test]
    fn enforce_refuses_what_it_cannot_confine() {
        let broken = Backend(Err("no landlock".into()));
        assert!(matches!(decide(SandboxMode::Enforce, Some(&broken), "p", &declared()), SandboxDecision::Refuse(_)));
        assert!(matches!(decide(SandboxMode::Enforce, None, "p", &declared()), SandboxDecision::Refuse(_)));
        let backend = Backend(Ok(()));
        assert!(matches!(
            decide(SandboxMode::Enforce, Some(&backend), "p", &Permissions::default()),
            SandboxDecision::Refuse(_)
        ));
        assert!(matches!(decide(SandboxMode::Enforce, Some(&backend), "p", &declared()), SandboxDecision::Confined(_)));
    }
}
