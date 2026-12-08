//! How a host's sandbox is used when a process plugin starts: the backend is asked
//! first, with what the manifest declares, and a backend that fails stops the
//! start, so a plugin never runs without the confinement it was loaded with.

#![cfg(all(feature = "process", feature = "sandbox"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use futures::future::BoxFuture;
use graphrt_plugin::{
    ExecPermission, LoadedManifest, Permissions, PluginError, PluginHost, PluginManifest, PluginSandbox, SandboxLaunch,
    SandboxMode, SandboxRequest,
};

/// What the fake backend was asked.
#[derive(Clone, Debug, Default)]
struct Seen {
    plugin: String,
    dir: PathBuf,
    program: PathBuf,
    permissions: Permissions,
    files_dir: Option<PathBuf>,
    files_dir_existed: bool,
    files_write: bool,
}

#[derive(Debug)]
struct Fake {
    seen: Mutex<Vec<Seen>>,
    can_enforce: Result<(), String>,
}

impl Fake {
    fn new(can_enforce: Result<(), String>) -> Arc<Self> {
        Arc::new(Self { seen: Mutex::new(Vec::new()), can_enforce })
    }
}

impl PluginSandbox for Fake {
    fn check(&self, _permissions: &Permissions) -> Result<(), String> {
        self.can_enforce.clone()
    }

    fn launch<'a>(&'a self, request: &'a SandboxRequest<'a>) -> BoxFuture<'a, Result<SandboxLaunch, String>> {
        self.seen.lock().unwrap().push(Seen {
            plugin: request.plugin.to_owned(),
            dir: request.dir.to_path_buf(),
            program: request.program.to_path_buf(),
            permissions: request.permissions.clone(),
            files_dir: request.files_dir.clone(),
            files_dir_existed: request.files_dir.as_ref().is_some_and(|dir| dir.is_dir()),
            files_write: request.files_write,
        });
        Box::pin(async { Err("the fake sandbox refuses".to_owned()) })
    }
}

fn plugin(permissions: serde_json::Value) -> LoadedManifest {
    let manifest = serde_json::json!({
        "name": "boxed", "runtime": "process", "command": "python3", "args": ["plugin.py"],
        "permissions": permissions,
        "nodes": [{"kind": "boxed.run", "title": "Run"}]
    });
    LoadedManifest { manifest: PluginManifest::from_json(&manifest.to_string()).unwrap(), dir: std::env::temp_dir() }
}

#[tokio::test]
async fn the_backend_is_asked_with_the_declaration_and_its_failure_stops_the_start() {
    let backend = Fake::new(Ok(()));
    let mut host = PluginHost::new().with_sandbox(SandboxMode::Enforce, Some(backend.clone()));
    let info = host.add(plugin(serde_json::json!({"exec": false, "files": ["read", "write"]}))).unwrap();
    assert!(info.warnings.is_empty(), "{:?}", info.warnings);

    let error = host.refresh().await.unwrap_err();
    let PluginError::Runtime { message, .. } = &error else { panic!("{error:?}") };
    assert!(message.contains("cannot set up its sandbox: the fake sandbox refuses"), "{message}");

    let seen = backend.seen.lock().unwrap().clone();
    let seen = seen.first().expect("the backend was asked");
    assert_eq!(seen.plugin, "boxed");
    assert_eq!(seen.dir, std::env::temp_dir());
    assert_eq!(seen.program, PathBuf::from("python3"));
    assert_eq!(seen.permissions.exec, Some(ExecPermission::Any(false)));
    // The folder files travel in exists before the process starts, so a rule can name it.
    assert!(seen.files_dir.is_some() && seen.files_dir_existed, "{seen:?}");
    assert!(seen.files_write);
}

#[tokio::test]
async fn a_plugin_without_file_permissions_gets_no_file_directory() {
    let backend = Fake::new(Ok(()));
    let mut host = PluginHost::new().with_sandbox(SandboxMode::Warn, Some(backend.clone()));
    host.add(plugin(serde_json::json!({"fs": {"read": ["data"]}}))).unwrap();
    host.refresh().await.unwrap_err();
    let seen = backend.seen.lock().unwrap().clone();
    assert!(seen.first().is_some_and(|seen| seen.files_dir.is_none() && !seen.files_write));
}

#[test]
fn modes_decide_at_load_time() {
    let broken = Fake::new(Err("no landlock".into()));
    // enforce: a declaration the host cannot enforce, and a plugin that declares nothing, do not load.
    let mut host = PluginHost::new().with_sandbox(SandboxMode::Enforce, Some(broken.clone()));
    let error = host.add(plugin(serde_json::json!({"exec": false}))).unwrap_err().to_string();
    assert!(error.contains("cannot enforce") && error.contains("no landlock"), "{error}");
    let mut host = PluginHost::new().with_sandbox(SandboxMode::Enforce, Some(Fake::new(Ok(()))));
    assert!(host.add(plugin(serde_json::json!({"network": true}))).unwrap_err().to_string().contains("declares no"));
    // warn: both load, with a warning that says what is not enforced.
    let mut host = PluginHost::new().with_sandbox(SandboxMode::Warn, Some(broken));
    let info = host.add(plugin(serde_json::json!({"exec": false}))).unwrap();
    assert!(info.warnings.iter().any(|w| w.contains("NOT enforced")), "{:?}", info.warnings);
    // A host without any backend says the same.
    let mut host = PluginHost::new().with_sandbox(SandboxMode::Warn, None);
    let info = host.add(plugin(serde_json::json!({"exec": false}))).unwrap();
    assert!(info.warnings.iter().any(|w| w.contains("no plugin sandbox")), "{:?}", info.warnings);
    // off (the default of a library host): nothing is said.
    let mut host = PluginHost::new();
    assert!(host.add(plugin(serde_json::json!({"exec": false}))).unwrap().warnings.is_empty());
}

#[test]
fn untrusted_plugins_lose_named_secrets_like_all_secrets() {
    let mut host = PluginHost::new();
    let info = host.add(plugin(serde_json::json!({"secret_names": ["token"]}))).unwrap();
    assert!(info.permissions.secret_names.is_empty());
    assert!(info.warnings.iter().any(|w| w.contains("plaintext secrets")), "{:?}", info.warnings);
    let mut host = PluginHost::new().trust("boxed");
    let info = host.add(plugin(serde_json::json!({"secret_names": ["token"]}))).unwrap();
    assert_eq!(info.permissions.secret_names, ["token"]);
}
