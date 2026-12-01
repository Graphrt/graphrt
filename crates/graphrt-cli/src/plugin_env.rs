//! Provisioning the `environment` of process plugins (a Python version and its
//! locked packages) with `uv`, so plugins written in Python run on hosts without
//! Python, such as the distroless container image.
//!
//! Everything lands under one runtime directory (`$GRAPHRT_RUNTIME_DIR`, default
//! `~/.graphrt/runtimes`), which a volume can hold or an image build can fill:
//!
//! - `uv/<version>-<target>/uv`: the pinned `uv` release, its archive checked
//!   against the SHA-256 compiled into this binary;
//! - `python/`: interpreters `uv python install` downloaded (uv checks each
//!   archive against the checksum it ships with);
//! - `cache/`: uv's package cache (wheels), so a rebuild works offline;
//! - `envs/<plugin>-<key>/`: one virtual environment per Python version and
//!   lockfile content, with a `graphrt-env.json` marker written last.
//!
//! Packages are installed with `--require-hashes` and `--only-binary :all:`: a
//! requirement without a hash, a hash that does not match, or a package that
//! would have to be built from source (running its build scripts) fails the
//! plugin. Requirement files may not name indexes, links or local paths, so
//! packages come from the index uv is configured with (PyPI unless
//! `UV_DEFAULT_INDEX` is set).

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use graphrt_plugin::{Environment, EnvironmentProvider, LoadedManifest, LockfileKind};
use sha2::{Digest as _, Sha256};

use crate::plugin_catalog::archive::{ExtractLimits, extract_tar_gz};
use crate::plugin_catalog::fetch::{FetchLimits, Location, fetch_bytes};

/// The runtime directory (default `~/.graphrt/runtimes`).
pub const RUNTIME_DIR_ENV: &str = "GRAPHRT_RUNTIME_DIR";
/// `1` (or `true`): never download; environments must be in the runtime directory.
pub const RUNTIME_OFFLINE_ENV: &str = "GRAPHRT_RUNTIME_OFFLINE";
/// A `uv` executable to use instead of the pinned release.
pub const UV_ENV: &str = "GRAPHRT_UV";

/// The `uv` release downloaded when [`UV_ENV`] is not set.
pub const UV_VERSION: &str = "0.13.9";

/// SHA-256 of `uv-<target>.tar.gz` of [`UV_VERSION`], per target. Linux hosts
/// use the static musl build, which runs on glibc and musl systems alike.
const UV_RELEASES: &[(&str, &str)] = &[
    ("x86_64-unknown-linux-musl", "58ccf5f1792b8a5a88d01bc910ea131a8b3db4a319a17ad5fad75e0845a3e271"),
    ("aarch64-unknown-linux-musl", "37fbb7c5bc66cf99c12aa881949d216181e201dec449772c4329e56487d61179"),
    ("x86_64-apple-darwin", "617a3211261b0fc739562f0071aa34e9739797c510208ede8e2977c30903d041"),
    ("aarch64-apple-darwin", "5aeca67f2283f75235de40d0bd9c0a5bbc5fce23b6d48b3bf9fa1b2db08382ca"),
];

/// Host variables `uv` sees (its environment is cleared otherwise): what it needs
/// to run, proxies and certificates, and the few `UV_*` settings an operator
/// uses to point it at a mirror. Credentials of the host never reach it.
const UV_PASS_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "SYSTEMROOT",
    "TMPDIR",
    "TEMP",
    "TMP",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
    "UV_DEFAULT_INDEX",
    "UV_INDEX_URL",
    "UV_PYTHON_INSTALL_MIRROR",
    "UV_NATIVE_TLS",
    "UV_HTTP_TIMEOUT",
];

/// Name of the marker a finished environment holds.
const MARKER: &str = "graphrt-env.json";
/// Bumped when the layout of an environment changes, so old ones are rebuilt.
const KEY_VERSION: &str = "graphrt-env-v1";
/// The uv archive is about 20 MB.
const UV_ARCHIVE_MAX_BYTES: u64 = 128 * 1024 * 1024;
/// How much of a failing uv command's output an error quotes.
const ERROR_OUTPUT_CHARS: usize = 2000;

/// Prepares plugin environments with `uv` in a runtime directory.
#[derive(Debug)]
pub struct UvEnvironments {
    root: PathBuf,
    offline: bool,
    uv_override: Option<PathBuf>,
    /// One preparation at a time in this process (two plugins may share an
    /// interpreter download); other processes are kept apart by build directories
    /// of their own and an atomic rename.
    busy: Mutex<()>,
}

impl UvEnvironments {
    /// Settings from [`RUNTIME_DIR_ENV`], [`RUNTIME_OFFLINE_ENV`] and [`UV_ENV`].
    ///
    /// # Errors
    /// When no runtime directory is set and no home directory is known.
    pub fn from_env() -> Result<Self, String> {
        let root = match std::env::var_os(RUNTIME_DIR_ENV).filter(|v| !v.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => default_root()
                .ok_or_else(|| format!("set {RUNTIME_DIR_ENV}: no home directory to keep plugin runtimes in"))?,
        };
        let offline = std::env::var(RUNTIME_OFFLINE_ENV).is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"));
        let uv_override = std::env::var_os(UV_ENV).filter(|v| !v.is_empty()).map(PathBuf::from);
        Ok(Self::new(root, offline, uv_override))
    }

    /// Settings given explicitly.
    pub fn new(root: PathBuf, offline: bool, uv_override: Option<PathBuf>) -> Self {
        let root = std::path::absolute(&root).unwrap_or(root);
        Self { root, offline, uv_override, busy: Mutex::new(()) }
    }

    /// The runtime directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Remove uv and its download cache (`uv/`, `cache/`), keeping the Python
    /// builds and the environments, which run without them. Returns the bytes freed.
    ///
    /// # Errors
    /// When a directory cannot be removed.
    pub fn prune(&self) -> Result<u64, String> {
        let mut freed = 0;
        for name in ["uv", "cache"] {
            let dir = self.root.join(name);
            freed += dir_size(&dir);
            remove_dir_if_present(&dir)?;
        }
        Ok(freed)
    }

    /// Prepare `plugin`'s environment and return its interpreter.
    fn prepare_env(&self, plugin: &LoadedManifest, environment: &Environment) -> Result<PathBuf, String> {
        let _one_at_a_time = self.busy.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let inputs = EnvInputs::read(plugin, environment)?;
        // A requirements file is checked before anything is downloaded.
        if inputs.kind == Some(LockfileKind::Requirements)
            && let Some(content) = inputs.contents.first()
        {
            check_requirements(&String::from_utf8_lossy(content))?;
        }
        let key = inputs.key();
        let short_key = key.get(..16).unwrap_or(&key);
        let envs = self.root.join("envs");
        let target = envs.join(format!("{}-{short_key}", plugin.manifest.name));
        if is_ready(&target, &key) {
            return Ok(interpreter(&target));
        }
        if self.offline && !self.root.join("python").is_dir() {
            return Err(format!(
                "it is not in {} and {RUNTIME_OFFLINE_ENV} forbids downloads (prepare it with `graphrt plugin prepare`)",
                envs.display()
            ));
        }
        eprintln!(
            "plugin `{}`: preparing its {} environment in {} (once, then cached)",
            plugin.manifest.name,
            environment.label(),
            target.display()
        );
        std::fs::create_dir_all(&envs).map_err(|e| format!("cannot create {}: {e}", envs.display()))?;
        let building = envs.join(format!(".build-{short_key}-{}", std::process::id()));
        remove_dir_if_present(&building)?;
        let built = self.build(&inputs, &building, &key);
        if let Err(error) = built {
            let _partial_build_is_garbage = std::fs::remove_dir_all(&building);
            return Err(error);
        }
        if target.exists() {
            // Another process finished the same environment first, or an old one
            // without a valid marker is in the way.
            if is_ready(&target, &key) {
                let _ours_is_a_duplicate = std::fs::remove_dir_all(&building);
                return Ok(interpreter(&target));
            }
            remove_dir_if_present(&target)?;
        }
        if let Err(e) = std::fs::rename(&building, &target) {
            let _ours_is_a_duplicate = std::fs::remove_dir_all(&building);
            if is_ready(&target, &key) {
                return Ok(interpreter(&target));
            }
            return Err(format!("cannot move the environment to {}: {e}", target.display()));
        }
        Ok(interpreter(&target))
    }

    /// Create the virtual environment in `dir` and install the locked packages.
    fn build(&self, inputs: &EnvInputs, dir: &Path, key: &str) -> Result<(), String> {
        let uv = self.uv()?;
        let python = &inputs.python;
        if !self.offline {
            self.run_uv(&uv, &["python", "install", "--no-bin", python], "install Python")?;
        }
        let dir_arg = dir.to_string_lossy().into_owned();
        let venv =
            ["venv", "--quiet", "--no-project", "--relocatable", "--managed-python", "--python", python, &dir_arg];
        self.run_uv(&uv, &venv, "create the virtual environment")?;
        let requirements = match (&inputs.lockfile, inputs.kind) {
            (None, _) | (_, None) => None,
            (Some(lockfile), Some(LockfileKind::Requirements)) => Some(lockfile.clone()),
            (Some(lockfile), Some(LockfileKind::UvLock)) => {
                let project = lockfile.parent().unwrap_or(Path::new(".")).to_string_lossy().into_owned();
                let exported = dir.join("graphrt-requirements.txt");
                let output = exported.to_string_lossy().into_owned();
                let export = [
                    "export",
                    "--quiet",
                    "--frozen",
                    "--no-dev",
                    "--no-emit-workspace",
                    "--no-header",
                    "--format",
                    "requirements-txt",
                    "--project",
                    &project,
                    "--output-file",
                    &output,
                ];
                self.run_uv(&uv, &export, "export uv.lock")?;
                Some(exported)
            }
        };
        if let Some(requirements) = requirements {
            let text = std::fs::read_to_string(&requirements)
                .map_err(|e| format!("cannot read {}: {e}", requirements.display()))?;
            let packages = check_requirements(&text)?;
            if packages > 0 {
                let python_arg = interpreter(dir).to_string_lossy().into_owned();
                let requirements_arg = requirements.to_string_lossy().into_owned();
                let sync = [
                    "pip",
                    "sync",
                    "--quiet",
                    "--require-hashes",
                    "--only-binary",
                    ":all:",
                    "--python",
                    &python_arg,
                    &requirements_arg,
                ];
                self.run_uv(&uv, &sync, "install the locked packages")?;
            }
        }
        let marker = serde_json::json!({ "key": key, "python": python, "uv": UV_VERSION });
        let marker_path = dir.join(MARKER);
        let mut file =
            std::fs::File::create(&marker_path).map_err(|e| format!("cannot write {}: {e}", marker_path.display()))?;
        file.write_all(marker.to_string().as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|e| format!("cannot write {}: {e}", marker_path.display()))?;
        Ok(())
    }

    /// Run `uv args` with a cleared environment pointed at the runtime directory.
    fn run_uv(&self, uv: &Path, args: &[&str], what: &str) -> Result<(), String> {
        let mut command = Command::new(uv);
        command.args(args).current_dir(&self.root).env_clear();
        for name in UV_PASS_ENV {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command
            .env("UV_NO_CONFIG", "1")
            .env("UV_NO_PROGRESS", "1")
            .env("UV_NO_MODIFY_PATH", "1")
            .env("UV_LINK_MODE", "copy")
            .env("UV_PYTHON_INSTALL_DIR", self.root.join("python"))
            .env("UV_CACHE_DIR", self.root.join("cache"));
        if self.offline {
            command.env("UV_OFFLINE", "1").env("UV_PYTHON_DOWNLOADS", "never");
        }
        std::fs::create_dir_all(&self.root).map_err(|e| format!("cannot create {}: {e}", self.root.display()))?;
        let output = command.output().map_err(|e| format!("cannot run {}: {e}", uv.display()))?;
        if output.status.success() {
            return Ok(());
        }
        let mut text = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if text.is_empty() {
            text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        }
        let mut message = format!("uv could not {what} ({}): {}", output.status, tail(&text, ERROR_OUTPUT_CHARS));
        if text.contains("determine the libc") {
            // distroless/static and other images without a C library.
            message.push_str(
                "\n  hint: the Python builds uv installs need glibc: build the graphrt image with \
                 --build-arg RUNTIME=python (distroless/cc, docs/deploy.md, \"Python plugins\")",
            );
        }
        Err(message)
    }

    /// The `uv` to run: [`UV_ENV`], else the pinned release (downloaded once and
    /// checked), else `uv` on PATH on targets without a pinned release.
    fn uv(&self) -> Result<PathBuf, String> {
        if let Some(uv) = &self.uv_override {
            return Ok(uv.clone());
        }
        let Some((target, sha256)) = uv_release() else {
            return Ok(PathBuf::from("uv"));
        };
        let dir = self.root.join("uv").join(format!("{UV_VERSION}-{target}"));
        let binary = dir.join("uv");
        if binary.is_file() {
            return Ok(binary);
        }
        if self.offline {
            return Err(format!(
                "uv {UV_VERSION} is not in {} and {RUNTIME_OFFLINE_ENV} forbids downloads (set {UV_ENV})",
                dir.display()
            ));
        }
        let url = format!("https://github.com/astral-sh/uv/releases/download/{UV_VERSION}/uv-{target}.tar.gz");
        let limits = FetchLimits { max_bytes: UV_ARCHIVE_MAX_BYTES, timeout: Duration::from_secs(300) };
        let archive = fetch_bytes(&Location::Https(url), limits)?;
        let actual = hex(&Sha256::digest(&archive));
        if actual != sha256 {
            return Err(format!("uv {UV_VERSION} archive checksum mismatch: expected {sha256}, got {actual}"));
        }
        let unpacked = self.root.join("uv").join(format!(".unpack-{}", std::process::id()));
        remove_dir_if_present(&unpacked)?;
        std::fs::create_dir_all(&unpacked).map_err(|e| format!("cannot create {}: {e}", unpacked.display()))?;
        let extracted =
            extract_tar_gz(&archive, &unpacked, ExtractLimits { max_total_bytes: 512 << 20, max_entries: 64 })
                .and_then(|()| {
                    let inner = unpacked.join(format!("uv-{target}"));
                    if inner.join("uv").is_file() {
                        Ok(inner)
                    } else {
                        Err(format!("the uv archive has no `uv-{target}/uv`"))
                    }
                })
                .and_then(|inner| {
                    if dir.exists() {
                        return Ok(());
                    }
                    std::fs::rename(&inner, &dir).map_err(|e| format!("cannot move uv to {}: {e}", dir.display()))
                });
        let _unpack_dir_is_garbage = std::fs::remove_dir_all(&unpacked);
        extracted?;
        if binary.is_file() { Ok(binary) } else { Err(format!("uv is missing from {}", dir.display())) }
    }
}

impl EnvironmentProvider for UvEnvironments {
    fn prepare(&self, plugin: &LoadedManifest, environment: &Environment) -> Result<PathBuf, String> {
        self.prepare_env(plugin, environment)
    }
}

/// What an environment is built from; its hash names the environment.
struct EnvInputs {
    python: String,
    kind: Option<LockfileKind>,
    lockfile: Option<PathBuf>,
    /// The lockfile, and for `uv.lock` its `pyproject.toml`.
    contents: Vec<Vec<u8>>,
}

impl EnvInputs {
    fn read(plugin: &LoadedManifest, environment: &Environment) -> Result<Self, String> {
        // uv runs in the runtime directory, so the path must not depend on the current one.
        let lockfile = environment.lockfile.as_deref().map(|l| {
            let path = plugin.resolve(l);
            std::path::absolute(&path).unwrap_or(path)
        });
        let kind = environment.lockfile_kind();
        let mut contents = Vec::new();
        if let Some(path) = &lockfile {
            reject_symlink(path)?;
            contents.push(std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?);
            if kind == Some(LockfileKind::UvLock) {
                let pyproject = path.with_file_name("pyproject.toml");
                reject_symlink(&pyproject)?;
                contents.push(std::fs::read(&pyproject).map_err(|e| {
                    format!("uv.lock needs its pyproject.toml beside it: {}: {e}", pyproject.display())
                })?);
            }
        }
        Ok(Self { python: environment.python.clone(), kind, lockfile, contents })
    }

    /// SHA-256 over the version, the target and the lockfile contents.
    fn key(&self) -> String {
        let mut hasher = Sha256::new();
        for part in [KEY_VERSION, &self.python, std::env::consts::OS, std::env::consts::ARCH] {
            hasher.update(part.as_bytes());
            hasher.update([0]);
        }
        let kind = match self.kind {
            None => "none",
            Some(LockfileKind::Requirements) => "requirements",
            Some(LockfileKind::UvLock) => "uv.lock",
        };
        hasher.update(kind.as_bytes());
        for content in &self.contents {
            hasher.update([0]);
            hasher.update((content.len() as u64).to_le_bytes());
            hasher.update(content);
        }
        hex(&hasher.finalize())
    }
}

/// Check a requirements file: every requirement pinned with `==` and followed by
/// at least one `--hash=sha256:...`, and nothing else (no index, link, editable,
/// nested file or direct URL), so it can only install the exact wheels it lists
/// from the configured index. Returns the number of packages.
///
/// # Errors
/// A message quoting the first line that breaks a rule.
pub fn check_requirements(text: &str) -> Result<usize, String> {
    let mut packages = 0;
    for requirement in logical_lines(text) {
        let mut parts = requirement.split_whitespace();
        let Some(spec) = parts.next() else { continue };
        let refuse = |why: &str| Err(format!("requirement `{}` {why}", tail(&requirement, 200)));
        if spec.starts_with('-') {
            return refuse("is an option; only pinned packages with `--hash` are allowed");
        }
        if spec.contains("://") || spec.contains('@') || spec.starts_with('.') || spec.contains('/') {
            return refuse("is a URL or path; only packages from the index are allowed");
        }
        let name_and_version = spec.split(';').next().unwrap_or(spec);
        if !name_and_version.contains("==") || name_and_version.contains('*') {
            return refuse("must pin an exact version with `==`");
        }
        let mut hashes = 0;
        for option in parts {
            if option == ";" || option.starts_with("python_") || option.starts_with("sys_platform") {
                continue;
            }
            match option.strip_prefix("--hash=") {
                Some(hash) if hash.starts_with("sha256:") => hashes += 1,
                Some(_) => return refuse("has a hash that is not sha256"),
                None if option.starts_with('-') => return refuse("has an option other than `--hash`"),
                None => {}
            }
        }
        if hashes == 0 {
            return refuse("has no `--hash=sha256:...` (generate the file with `--generate-hashes`)");
        }
        packages += 1;
    }
    Ok(packages)
}

/// Requirement lines with comments removed and `\` continuations joined.
fn logical_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for raw in text.lines() {
        let without_comment = match raw.find(" #").or_else(|| raw.trim_start().starts_with('#').then_some(0)) {
            Some(at) => raw.get(..at).unwrap_or_default(),
            None => raw,
        };
        let trimmed = without_comment.trim_end();
        if let Some(continued) = trimmed.strip_suffix('\\') {
            current.push_str(continued);
            current.push(' ');
            continue;
        }
        current.push_str(trimmed);
        if !current.trim().is_empty() {
            lines.push(current.trim().to_owned());
        }
        current.clear();
    }
    if !current.trim().is_empty() {
        lines.push(current.trim().to_owned());
    }
    lines
}

/// Whether `dir` holds a finished environment built from `key`.
fn is_ready(dir: &Path, key: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(dir.join(MARKER)) else { return false };
    let marker: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    marker.get("key").and_then(serde_json::Value::as_str) == Some(key) && interpreter(dir).exists()
}

/// The interpreter of the virtual environment in `dir`.
fn interpreter(dir: &Path) -> PathBuf {
    if cfg!(windows) { dir.join("Scripts").join("python.exe") } else { dir.join("bin").join("python") }
}

/// The pinned uv release for this host, if there is one.
fn uv_release() -> Option<(&'static str, &'static str)> {
    let target = match (std::env::consts::ARCH, std::env::consts::OS) {
        ("x86_64", "linux") => "x86_64-unknown-linux-musl",
        ("aarch64", "linux") => "aarch64-unknown-linux-musl",
        ("x86_64", "macos") => "x86_64-apple-darwin",
        ("aarch64", "macos") => "aarch64-apple-darwin",
        _ => return None,
    };
    UV_RELEASES.iter().find(|(t, _)| *t == target).copied()
}

/// `~/.graphrt/runtimes`.
fn default_root() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join(".graphrt").join("runtimes"))
}

fn reject_symlink(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("{} is a symlink; lockfiles must be files in the plugin directory", path.display()))
        }
        _ => Ok(()),
    }
}

/// Total size of the files under `dir` (0 when it is missing). Symlinks are not followed.
fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .filter_map(Result::ok)
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => dir_size(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

fn remove_dir_if_present(dir: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot remove {}: {e}", dir.display())),
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
        let _infallible = write!(out, "{b:02x}");
        out
    })
}

/// The last `max` characters of `text`.
fn tail(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let skipped: String = text.chars().skip(count - max).collect();
    format!("...{skipped}")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const HASH: &str = "--hash=sha256:1e61c37477a1626458e36f7b1d82aa5c9b094fa4802892072e49de9c60c4c926";

    #[test]
    fn hashed_pins_pass_the_requirements_check() {
        let text = format!(
            "# generated\nsix==1.16.0 \\\n    {HASH} \\\n    {HASH}\n    # via -r req.in\n\
             tomli==2.0.1 ; python_version < \"3.11\" \\\n    {HASH}\n"
        );
        assert_eq!(check_requirements(&text).unwrap(), 2);
        assert_eq!(check_requirements("# nothing\n\n").unwrap(), 0);
    }

    #[test]
    fn the_requirements_check_refuses_what_could_reach_other_sources_or_skip_hashes() {
        let refused = [
            "six==1.16.0\n".to_owned(),
            format!("six>=1.16 {HASH}\n"),
            format!("six==1.* {HASH}\n"),
            format!("--index-url https://example.com/simple\nsix==1.16.0 {HASH}\n"),
            format!("--extra-index-url https://example.com/simple\nsix==1.16.0 {HASH}\n"),
            format!("-e ./local\nsix==1.16.0 {HASH}\n"),
            format!("-r other.txt\nsix==1.16.0 {HASH}\n"),
            format!("six @ https://example.com/six.whl {HASH}\n"),
            format!("./six.whl {HASH}\n"),
            "six==1.16.0 --hash=md5:abc\n".to_owned(),
            format!("six==1.16.0 --no-binary :all: {HASH}\n"),
        ];
        for text in refused {
            assert!(check_requirements(&text).is_err(), "must be refused:\n{text}");
        }
    }

    #[test]
    fn the_key_changes_with_the_version_and_the_lockfile() {
        let inputs = |python: &str, lock: &[u8]| EnvInputs {
            python: python.into(),
            kind: Some(LockfileKind::Requirements),
            lockfile: None,
            contents: vec![lock.to_vec()],
        };
        let base = inputs("3.12.8", b"a").key();
        assert_eq!(base, inputs("3.12.8", b"a").key());
        assert_ne!(base, inputs("3.12.9", b"a").key());
        assert_ne!(base, inputs("3.12.8", b"b").key());
    }

    #[test]
    fn a_ready_environment_needs_the_marker_with_its_key_and_the_interpreter() {
        let dir = std::env::temp_dir().join(format!("graphrt-env-ready-{}", std::process::id()));
        let _fresh = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(interpreter(&dir).parent().unwrap()).unwrap();
        assert!(!is_ready(&dir, "k1"), "no marker");
        std::fs::write(dir.join(MARKER), r#"{"key":"k1"}"#).unwrap();
        assert!(!is_ready(&dir, "k1"), "no interpreter");
        std::fs::write(interpreter(&dir), b"").unwrap();
        assert!(is_ready(&dir, "k1"));
        assert!(!is_ready(&dir, "k2"), "another lockfile");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn offline_without_a_prepared_environment_fails_without_downloading() {
        let root = std::env::temp_dir().join(format!("graphrt-env-offline-{}", std::process::id()));
        let _fresh = std::fs::remove_dir_all(&root);
        let plugin_dir = root.join("plugin");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join("graphrt-plugin.json"),
            r#"{"name":"py","runtime":"process","command":"python","args":["p.py"],"environment":{"python":"3.12.8"}}"#,
        )
        .unwrap();
        let plugin = LoadedManifest::from_dir(&plugin_dir).unwrap();
        let graphrt_plugin::Runtime::Process(process) = &plugin.manifest.runtime else { panic!("process") };
        let environment = process.environment.clone().unwrap();
        let provider = UvEnvironments::new(root.join("runtimes"), true, Some(PathBuf::from("/nonexistent/uv")));
        let error = provider.prepare(&plugin, &environment).unwrap_err();
        assert!(error.contains(RUNTIME_OFFLINE_ENV), "{error}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn every_pinned_uv_checksum_is_a_sha256() {
        for (target, sha256) in UV_RELEASES {
            assert_eq!(sha256.len(), 64, "{target}");
            assert!(sha256.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()), "{target}");
        }
    }
}
