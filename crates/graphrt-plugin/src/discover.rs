//! Plugin discovery, installation and integrity checks.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::PluginError;
use crate::manifest::{LoadedManifest, manifest_in};

/// Environment variable listing extra plugin directories.
pub const PLUGIN_PATH_ENV: &str = "GRAPHRT_PLUGIN_PATH";

/// Default plugin search paths: `$GRAPHRT_PLUGIN_PATH` entries, then `~/.graphrt/plugins`.
pub fn default_plugin_paths() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = match std::env::var_os(PLUGIN_PATH_ENV) {
        Some(v) => std::env::split_paths(&v).filter(|p| !p.as_os_str().is_empty()).collect(),
        None => Vec::new(),
    };
    if let Some(dir) = default_install_dir() {
        paths.push(dir);
    }
    paths
}

/// `~/.graphrt/plugins`, if a home directory is known.
pub fn default_install_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".graphrt").join("plugins"))
}

/// A file a person puts in a plugin directory to switch it off: [`discover`] skips a directory that has it. graphrt
/// never writes it (a plugin can write in its own directory, so what a rule decides is kept in
/// [`crate::state`], outside it).
pub const DISABLED_MARKER: &str = ".graphrt-disabled";

/// Who made a [`DisabledMarker`].
#[cfg(feature = "yank-disable")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MarkerSource {
    /// A rule (the marketplace yanked the installed version as malware). Lifted by the same rule when a later verified
    /// head no longer yanks that version.
    Auto,
    /// A person. Never touched by a rule.
    User,
}

#[cfg(feature = "yank-disable")]
/// `disabled` in the state file of a plugin: why it is not loaded, and who decided it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DisabledMarker {
    /// What it was disabled for: `malware`.
    pub class: String,
    /// A rule (`auto`) or a person (`user`).
    pub source: MarkerSource,
    /// The version that was yanked.
    pub version: String,
    /// `seq` of the verified head that said so.
    pub head_seq: u64,
    /// When, UTC, `YYYY-MM-DDTHH:MM:SSZ`.
    pub time: String,
    /// Where the plugin folder was moved to, when it could be.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quarantined_to: Option<String>,
}

#[cfg(feature = "yank-disable")]
impl DisabledMarker {
    /// The sentence that says why a plugin is not loaded.
    pub fn explain(&self) -> String {
        let who = match self.source {
            MarkerSource::Auto => "automatically, because the marketplace yanked it".to_owned(),
            MarkerSource::User => "by you".to_owned(),
        };
        let what = match (self.source, self.class.as_str()) {
            (MarkerSource::Auto, "malware") => {
                format!(" as malware (version {}, marketplace head {}, {})", self.version, self.head_seq, self.time)
            }
            _ => String::new(),
        };
        let undo = match self.source {
            MarkerSource::Auto => {
                "It is enabled again when a later marketplace head no longer yanks that version; `graphrt plugin remove` removes it."
            }
            MarkerSource::User => {
                "Delete its file in the `plugins-state` directory next to `plugins` to enable it again."
            }
        };
        format!("disabled {who}{what}. {undo}")
    }
}

/// A plugin directory that is disabled, and so was not found by [`discover`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisabledPlugin {
    /// The plugin directory.
    pub dir: PathBuf,
    /// The manifest in it.
    pub manifest: PathBuf,
    /// Why it is not loaded, as a sentence (who disabled it, and how to enable it again). Text of a local file: a caller
    /// that prints it to a terminal cleans it.
    pub explanation: String,
}

/// The sentence that says why the plugin in `dir` is disabled, `None` when it is not. `state` is the state of the
/// install directory it is in (its disabled record decides first), then a file that a person put in the directory.
#[cfg(feature = "yank-disable")]
fn disabled_explanation(dir: &Path, state: Option<&crate::state::PluginState>) -> Option<String> {
    use crate::state::Stored;
    if let (Some(state), Some(folder)) = (state, dir.file_name().and_then(|name| name.to_str())) {
        match state.read(folder) {
            Stored::Record(record) => {
                if let Some(marker) = record.disabled {
                    return Some(marker.explain());
                }
                #[cfg(feature = "sandbox")]
                if let Some(approved) = &record.approved
                    && let Some(why) = widened_since_approval(dir, approved)
                {
                    return Some(why);
                }
            }
            Stored::Unreadable(why) => {
                return Some(format!(
                    "disabled: its state file in `{}` cannot be read ({why}). Fix or delete that file to enable it.",
                    state.dir().display()
                ));
            }
            Stored::Missing => {}
        }
    }
    folder_marker_explanation(dir)
}

/// Why the plugin in `dir` is not loaded when its manifest asks for more than what was approved for it: whatever
/// changed the folder after its install (a copy over it, a `git pull`, another program) did not go through the check
/// of `graphrt plugin install`. A manifest that does not read is left to the loader, which says why.
#[cfg(all(feature = "yank-disable", feature = "sandbox"))]
fn widened_since_approval(dir: &Path, approved: &crate::approval::ApprovedPermissions) -> Option<String> {
    let manifest = manifest_in(dir).and_then(|path| crate::manifest::PluginManifest::from_file(&path).ok())?;
    let difference = crate::approval::widened_since_approval(approved, &manifest.permissions)?;
    Some(crate::approval::not_loaded_message(&manifest.name, approved, &difference))
}

#[cfg(not(feature = "yank-disable"))]
fn disabled_explanation(dir: &Path, _state: Option<&()>) -> Option<String> {
    folder_marker_explanation(dir)
}

fn folder_marker_explanation(dir: &Path) -> Option<String> {
    std::fs::symlink_metadata(dir.join(DISABLED_MARKER))
        .ok()
        .map(|_| format!("disabled: it has a `{DISABLED_MARKER}` file; delete the file to enable it"))
}

/// What [`discover_all`] found: the plugins to load and the ones that are disabled.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Discovery {
    pub found: Vec<PathBuf>,
    pub disabled: Vec<DisabledPlugin>,
}

/// Find plugin manifests under `paths`. A path that is itself a plugin directory
/// is returned directly; otherwise its direct subdirectories are scanned.
/// Missing paths are skipped. Results are sorted for determinism. A plugin that is disabled (a disabled record in the
/// state directory next to the one it is in, or a [`DISABLED_MARKER`] file) is not returned (see [`discover_all`] to
/// know which). The decision is read from graphrt's own files, never from the plugin's manifest.
pub fn discover(paths: &[PathBuf]) -> Vec<PathBuf> {
    discover_all(paths).found
}

/// [`discover`], and the plugins it skipped because they are disabled, so that a caller can say so.
pub fn discover_all(paths: &[PathBuf]) -> Discovery {
    let mut discovery = Discovery::default();
    let mut take = |manifest: PathBuf, state: Option<&_>| {
        let dir = manifest.parent().map(Path::to_path_buf).unwrap_or_default();
        match disabled_explanation(&dir, state) {
            Some(explanation) => discovery.disabled.push(DisabledPlugin { dir, manifest, explanation }),
            None => discovery.found.push(manifest),
        }
    };
    for path in paths {
        if let Some(manifest) = manifest_in(path) {
            // A path that is a plugin folder itself: its state is the one of the install directory it is in.
            #[cfg(feature = "yank-disable")]
            let state = path.parent().and_then(crate::state::PluginState::beside);
            #[cfg(not(feature = "yank-disable"))]
            let state: Option<()> = None;
            take(manifest, state.as_ref());
            continue;
        }
        let Ok(entries) = std::fs::read_dir(path) else { continue };
        let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort_unstable();
        #[cfg(feature = "yank-disable")]
        let state = crate::state::PluginState::beside(path);
        #[cfg(not(feature = "yank-disable"))]
        let state: Option<()> = None;
        for manifest in dirs.iter().filter_map(|d| manifest_in(d)) {
            take(manifest, state.as_ref());
        }
    }
    discovery
}

/// Lowercase hex SHA-256 of a file, read in chunks (no whole-file buffer).
pub fn sha256_file(path: &Path) -> Result<String, PluginError> {
    use std::io::Read;
    let io = |e: std::io::Error| PluginError::Io { path: path.to_path_buf(), message: e.to_string() };
    let mut file = std::fs::File::open(path).map_err(io)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(io)?;
        if n == 0 {
            break;
        }
        hasher.update(buf.get(..n).unwrap_or_default());
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Verify every `checksums` entry of a manifest.
///
/// Limits (see `docs/plugins.md`): the hashes live in the manifest they protect,
/// so they detect corruption and partial edits, not an attacker who can rewrite
/// the plugin directory; files are hashed and then executed by path. Keep plugin
/// directories writable only by the operator. Symlinked files are rejected so a
/// pinned path cannot be redirected outside the plugin directory.
pub fn verify_checksums(plugin: &LoadedManifest) -> Result<(), PluginError> {
    for (file, expected) in &plugin.manifest.checksums {
        let path = plugin.resolve(file);
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|e| PluginError::Io { path: path.clone(), message: e.to_string() })?;
        if !meta.file_type().is_file() {
            return Err(PluginError::Manifest(format!(
                "plugin `{}`: checksum path `{file}` must be a regular file (not a symlink or directory)",
                plugin.manifest.name
            )));
        }
        let actual = sha256_file(&path)?;
        if !actual.eq_ignore_ascii_case(expected.trim()) {
            return Err(PluginError::Checksum { plugin: plugin.manifest.name.clone(), file: file.clone() });
        }
    }
    Ok(())
}

/// Copy the plugin in `src` into `<dest_root>/<name>` (replacing an existing copy)
/// and return the installed manifest.
pub fn install_from_dir(src: &Path, dest_root: &Path) -> Result<LoadedManifest, PluginError> {
    install_from_dir_with(src, dest_root, &|_| Ok(()))
}

/// What a host decides about a plugin before it replaces the installed copy: `Err` stops the install and leaves the
/// installed copy as it is (the permissions it asks for were not approved, see [`crate::approval`]).
pub type InstallReview<'a> = &'a dyn Fn(&LoadedManifest) -> Result<(), PluginError>;

/// [`install_from_dir`], after `review` has looked at the verified manifest of `src` and let it through.
///
/// # Errors
/// Those of [`install_from_dir`], and what `review` returns.
pub fn install_from_dir_with(
    src: &Path,
    dest_root: &Path,
    review: InstallReview<'_>,
) -> Result<LoadedManifest, PluginError> {
    let source = LoadedManifest::from_dir(src)?;
    verify_checksums(&source)?;
    review(&source)?;
    let target = dest_root.join(&source.manifest.name);
    let staging = dest_root.join(format!(".{}.installing", source.manifest.name));
    let io = |path: &Path, e: std::io::Error| PluginError::Io { path: path.to_path_buf(), message: e.to_string() };
    std::fs::create_dir_all(dest_root).map_err(|e| io(dest_root, e))?;
    if staging.exists() {
        std::fs::remove_dir_all(&staging).map_err(|e| io(&staging, e))?;
    }
    copy_dir(&source.dir, &staging)?;
    if target.exists() {
        std::fs::remove_dir_all(&target).map_err(|e| io(&target, e))?;
    }
    std::fs::rename(&staging, &target).map_err(|e| io(&target, e))?;
    // What graphrt knew about the plugin that was there is not about this one (the caller records the new install).
    #[cfg(feature = "yank-disable")]
    if let Some(state) = crate::state::PluginState::beside(dest_root) {
        let _ = state.forget_install(&source.manifest.name);
    }
    LoadedManifest::from_dir(&target)
}

/// Clone a git repository (optionally at `rev`, a branch or tag) and install the
/// plugin at its root. Requires the `git` executable.
///
/// For a repository holding several plugins in subdirectories, use
/// [`install_from_git_subdir`].
#[cfg(feature = "git")]
pub fn install_from_git(url: &str, rev: Option<&str>, dest_root: &Path) -> Result<LoadedManifest, PluginError> {
    clone_and_install(url, rev, None, dest_root, &|_| Ok(()))
}

/// [`install_from_git`], after `review` has looked at the manifest and let it through.
///
/// # Errors
/// Those of [`install_from_git`], and what `review` returns.
#[cfg(feature = "git")]
pub fn install_from_git_with(
    url: &str,
    rev: Option<&str>,
    dest_root: &Path,
    review: InstallReview<'_>,
) -> Result<LoadedManifest, PluginError> {
    clone_and_install(url, rev, None, dest_root, review)
}

/// Clone a git repository (optionally at `rev`, a branch or tag) and install the
/// plugin in its subdirectory `subdir` (for example `whatsapp-api` in a
/// monorepo with one plugin per directory). Requires the `git` executable.
///
/// `subdir` must be a relative path inside the repository: absolute paths,
/// `..` components and symlinks anywhere along the path are rejected. Only the
/// subdirectory's contents are installed, after the same manifest, name and
/// checksum checks as [`install_from_dir`].
///
/// # Errors
/// [`PluginError::Install`] for an unsafe or missing `subdir` or a failed
/// clone; any error of [`install_from_dir`] for the plugin itself.
///
/// # Example
/// ```no_run
/// # fn demo() -> Result<(), graphrt_plugin::PluginError> {
/// let dest = graphrt_plugin::default_install_dir().unwrap_or_default();
/// graphrt_plugin::install_from_git_subdir(
///     "https://github.com/Graphrt/graphrt-plugins",
///     Some("main"),
///     "whatsapp-api",
///     &dest,
/// )?;
/// # Ok(()) }
/// ```
#[cfg(feature = "git")]
pub fn install_from_git_subdir(
    url: &str,
    rev: Option<&str>,
    subdir: &str,
    dest_root: &Path,
) -> Result<LoadedManifest, PluginError> {
    install_from_git_subdir_with(url, rev, subdir, dest_root, &|_| Ok(()))
}

/// [`install_from_git_subdir`], after `review` has looked at the manifest and let it through.
///
/// # Errors
/// Those of [`install_from_git_subdir`], and what `review` returns.
#[cfg(feature = "git")]
pub fn install_from_git_subdir_with(
    url: &str,
    rev: Option<&str>,
    subdir: &str,
    dest_root: &Path,
    review: InstallReview<'_>,
) -> Result<LoadedManifest, PluginError> {
    let relative = validate_subdir(subdir)?;
    clone_and_install(url, rev, Some(&relative), dest_root, review)
}

#[cfg(feature = "git")]
fn clone_and_install(
    url: &str,
    rev: Option<&str>,
    subdir: Option<&Path>,
    dest_root: &Path,
    review: InstallReview<'_>,
) -> Result<LoadedManifest, PluginError> {
    if url.starts_with('-') || rev.is_some_and(|r| r.starts_with('-')) {
        return Err(PluginError::Install("invalid git url or revision".into()));
    }
    let scratch = create_private_temp_dir()?;
    let checkout = scratch.join("repository");
    let result = clone_repository(url, rev, &checkout).and_then(|()| match subdir {
        Some(relative) => {
            resolve_subdir(&checkout, relative).and_then(|dir| install_from_dir_with(&dir, dest_root, review))
        }
        None => install_from_dir_with(&checkout, dest_root, review),
    });
    let _cleanup = std::fs::remove_dir_all(&scratch);
    result
}

/// A new temporary directory, owner-only (`0700`) on Unix, to clone into.
/// `git clone` creates the checkout with the umask's mode, and its files are
/// checksum-verified and then copied, so no other local user may be able to
/// write there in between (a shared `/tmp` under a permissive umask).
#[cfg(feature = "git")]
fn create_private_temp_dir() -> Result<PathBuf, PluginError> {
    graphrt_core::private_fs::create_fresh_temp_dir("graphrt-plugin")
        .map_err(|e| PluginError::Io { path: std::env::temp_dir(), message: e.to_string() })
}

/// `git clone` of `url` into `checkout`, with the computer's own environment
/// (without an AppImage's entries, see `graphrt_core::child_env`).
#[cfg(feature = "git")]
fn clone_command(
    url: &str,
    rev: Option<&str>,
    checkout: &Path,
    fixes: &[graphrt_core::child_env::EnvFix],
) -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    graphrt_core::child_env::apply_env_fixes(&mut cmd, fixes);
    cmd.args(["clone", "--depth", "1", "--quiet"]);
    if let Some(rev) = rev {
        cmd.args(["--branch", rev]);
    }
    cmd.arg("--").arg(url).arg(checkout);
    cmd
}

#[cfg(feature = "git")]
fn clone_repository(url: &str, rev: Option<&str>, checkout: &Path) -> Result<(), PluginError> {
    let mut cmd = clone_command(url, rev, checkout, graphrt_core::child_env::host_env_fixes());
    let output = cmd.output().map_err(|e| PluginError::Install(format!("cannot run git: {e}")))?;
    if !output.status.success() {
        return Err(PluginError::Install(format!(
            "git clone failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

/// Check that `subdir` is a non-empty relative path without `..`, and return it
/// with `.` components dropped.
#[cfg(feature = "git")]
fn validate_subdir(subdir: &str) -> Result<PathBuf, PluginError> {
    use std::path::Component;
    let invalid = |reason: &str| PluginError::Install(format!("invalid subdirectory `{subdir}`: {reason}"));
    let mut relative = PathBuf::new();
    for component in Path::new(subdir).components() {
        match component {
            Component::Normal(part) => relative.push(part),
            Component::CurDir => {}
            Component::ParentDir => return Err(invalid("`..` is not allowed")),
            Component::RootDir | Component::Prefix(_) => {
                return Err(invalid("must be a path relative to the repository root"));
            }
        }
    }
    if relative.as_os_str().is_empty() {
        return Err(invalid("must name a directory inside the repository"));
    }
    Ok(relative)
}

/// Walk `relative` inside `checkout`, requiring every component to be a real
/// directory (not a symlink), so the plugin cannot come from outside the clone.
#[cfg(feature = "git")]
fn resolve_subdir(checkout: &Path, relative: &Path) -> Result<PathBuf, PluginError> {
    let mut dir = checkout.to_path_buf();
    for part in relative.components() {
        dir.push(part);
        let shown = dir.strip_prefix(checkout).unwrap_or(&dir).display().to_string();
        let meta = std::fs::symlink_metadata(&dir)
            .map_err(|_| PluginError::Install(format!("subdirectory `{shown}` does not exist in the repository")))?;
        if meta.file_type().is_symlink() {
            return Err(PluginError::Install(format!("subdirectory `{shown}` is a symlink, which is not allowed")));
        }
        if !meta.is_dir() {
            return Err(PluginError::Install(format!("subdirectory `{shown}` is not a directory")));
        }
    }
    if manifest_in(&dir).is_none() {
        return Err(PluginError::Install(format!(
            "subdirectory `{}` has no plugin manifest (graphrt-plugin.json or .yaml)",
            relative.display()
        )));
    }
    Ok(dir)
}

fn copy_dir(src: &Path, dst: &Path) -> Result<(), PluginError> {
    let io = |path: &Path, e: std::io::Error| PluginError::Io { path: path.to_path_buf(), message: e.to_string() };
    std::fs::create_dir_all(dst).map_err(|e| io(dst, e))?;
    for entry in std::fs::read_dir(src).map_err(|e| io(src, e))? {
        let entry = entry.map_err(|e| io(src, e))?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        let file_type = entry.file_type().map_err(|e| io(&from, e))?;
        if file_type.is_dir() {
            copy_dir(&from, &to)?;
        } else if file_type.is_file() {
            std::fs::copy(&from, &to).map_err(|e| io(&from, e))?;
        }
        // Symlinks are skipped: they could point outside the plugin directory.
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("graphrt-plugin-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn write_plugin(dir: &Path, name: &str, checksums: serde_json::Value) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("run.sh"), "echo hi").unwrap();
        let manifest = serde_json::json!({
            "name": name, "runtime": "process", "command": "sh", "args": ["run.sh"], "checksums": checksums
        });
        std::fs::write(dir.join("graphrt-plugin.json"), manifest.to_string()).unwrap();
    }

    #[test]
    fn discovers_and_installs() {
        let root = temp("discover");
        write_plugin(&root.join("b"), "b", serde_json::json!({}));
        write_plugin(&root.join("a"), "a", serde_json::json!({}));
        std::fs::create_dir_all(root.join("empty")).unwrap();
        let found = discover(&[root.clone(), root.join("missing")]);
        assert_eq!(found.len(), 2);
        assert!(found[0].ends_with("a/graphrt-plugin.json"));
        // A plugin directory passed directly.
        assert_eq!(discover(&[root.join("a")]).len(), 1);

        let dest = temp("install");
        let installed = install_from_dir(&root.join("a"), &dest).unwrap();
        assert_eq!(installed.manifest.name, "a");
        assert!(dest.join("a").join("run.sh").is_file());
        // Reinstall replaces.
        assert!(install_from_dir(&root.join("a"), &dest).is_ok());
    }

    #[test]
    fn checksums_are_enforced() {
        let root = temp("checksum");
        let digest = {
            std::fs::write(root.join("probe"), "echo hi").unwrap();
            sha256_file(&root.join("probe")).unwrap()
        };
        write_plugin(&root.join("ok"), "ok", serde_json::json!({"run.sh": digest}));
        assert!(verify_checksums(&LoadedManifest::from_dir(&root.join("ok")).unwrap()).is_ok());
        write_plugin(&root.join("bad"), "bad", serde_json::json!({"run.sh": "00ff"}));
        let bad = LoadedManifest::from_dir(&root.join("bad")).unwrap();
        assert!(matches!(verify_checksums(&bad), Err(PluginError::Checksum { .. })));
        assert!(install_from_dir(&root.join("bad"), &temp("dest-bad")).is_err());
    }

    #[cfg(all(feature = "git", unix))]
    #[test]
    fn git_checkouts_go_into_an_owner_only_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = create_private_temp_dir().unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[cfg(feature = "git")]
    #[test]
    fn git_clone_runs_with_the_host_env_without_the_appimage() {
        use graphrt_core::child_env::EnvFix;
        let fixes = [EnvFix::Remove("LD_LIBRARY_PATH".into()), EnvFix::Set("PATH".into(), "/usr/bin".into())];
        let command = clone_command("https://example.com/p.git", Some("v1"), Path::new("/tmp/checkout"), &fixes);
        let env: Vec<(String, Option<String>)> = command
            .get_envs()
            .map(|(name, value)| {
                (name.to_string_lossy().into_owned(), value.map(|value| value.to_string_lossy().into_owned()))
            })
            .collect();
        assert_eq!(env, [("LD_LIBRARY_PATH".into(), None), ("PATH".into(), Some("/usr/bin".into()))]);
        let args: Vec<String> = command.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
        assert_eq!(
            args,
            ["clone", "--depth", "1", "--quiet", "--branch", "v1", "--", "https://example.com/p.git", "/tmp/checkout"]
        );
    }

    /// Run `git` in `dir`, with an identity so commits work on any machine.
    #[cfg(feature = "git")]
    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com", "-c", "init.defaultBranch=main"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(status.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&status.stderr));
    }

    #[cfg(feature = "git")]
    fn has_git() -> bool {
        std::process::Command::new("git").arg("--version").output().is_ok_and(|o| o.status.success())
    }

    /// Commit everything in `repo` and return its `file://` URL (so `--depth` applies).
    #[cfg(feature = "git")]
    fn commit_repo(repo: &Path) -> String {
        git(repo, &["init", "--quiet"]);
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "--quiet", "-m", "fixture"]);
        git(repo, &["tag", "v1"]);
        format!("file://{}", repo.display())
    }

    #[cfg(feature = "git")]
    #[test]
    fn installs_plugins_from_monorepo_subdirectories() {
        if !has_git() {
            eprintln!("skipping: git is required");
            return;
        }
        let repo = temp("mono-repo");
        write_plugin(&repo.join("alpha"), "alpha", serde_json::json!({}));
        write_plugin(&repo.join("nested/beta"), "beta", serde_json::json!({}));
        std::fs::write(repo.join("README.md"), "collection").unwrap();
        let url = commit_repo(&repo);
        let dest = temp("mono-dest");

        let alpha = install_from_git_subdir(&url, Some("v1"), "alpha", &dest).unwrap();
        assert_eq!(alpha.manifest.name, "alpha");
        assert!(dest.join("alpha/run.sh").is_file());
        // Only the subdirectory is copied: nothing from the repository root.
        assert!(!dest.join("alpha/README.md").exists());
        assert!(!dest.join("alpha/nested").exists());

        let beta = install_from_git_subdir(&url, None, "./nested/beta/", &dest).unwrap();
        assert_eq!(beta.manifest.name, "beta");
        assert!(dest.join("beta/graphrt-plugin.json").is_file());
    }

    #[cfg(feature = "git")]
    #[test]
    fn root_install_from_git_is_unchanged() {
        if !has_git() {
            eprintln!("skipping: git is required");
            return;
        }
        let repo = temp("root-repo");
        write_plugin(&repo, "rooted", serde_json::json!({}));
        let url = commit_repo(&repo);
        let dest = temp("root-dest");
        let installed = install_from_git(&url, Some("v1"), &dest).unwrap();
        assert_eq!(installed.manifest.name, "rooted");
        assert!(dest.join("rooted/run.sh").is_file());
        assert!(!dest.join("rooted/.git").exists());
    }

    #[cfg(feature = "git")]
    #[test]
    fn unsafe_or_missing_subdirectories_are_rejected() {
        if !has_git() {
            eprintln!("skipping: git is required");
            return;
        }
        let outside = temp("mono-outside");
        write_plugin(&outside.join("evil"), "evil", serde_json::json!({}));
        let repo = temp("mono-bad-repo");
        write_plugin(&repo.join("good"), "good", serde_json::json!({}));
        std::fs::create_dir_all(repo.join("docs")).unwrap();
        std::fs::write(repo.join("docs/index.md"), "no manifest here").unwrap();
        std::fs::write(repo.join("file.txt"), "not a dir").unwrap();
        write_plugin(&repo.join("bad-sum"), "bad-sum", serde_json::json!({"run.sh": "00ff"}));
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("evil"), repo.join("escape")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("good", repo.join("alias")).unwrap();
        let url = commit_repo(&repo);
        let dest = temp("mono-bad-dest");

        let message = |subdir: &str| match install_from_git_subdir(&url, None, subdir, &dest) {
            Err(e) => e.to_string(),
            Ok(m) => format!("unexpectedly installed {}", m.manifest.name),
        };
        assert!(message("..").contains("`..` is not allowed"), "{}", message(".."));
        assert!(message("good/../../x").contains("`..` is not allowed"));
        assert!(message("/etc").contains("relative to the repository root"));
        assert!(message("").contains("must name a directory"));
        assert!(message(".").contains("must name a directory"));
        assert!(message("missing").contains("does not exist"));
        assert!(message("file.txt").contains("not a directory"));
        assert!(message("docs").contains("has no plugin manifest"));
        assert!(matches!(install_from_git_subdir(&url, None, "bad-sum", &dest), Err(PluginError::Checksum { .. })));
        #[cfg(unix)]
        {
            assert!(message("escape").contains("is a symlink"), "{}", message("escape"));
            assert!(message("alias").contains("is a symlink"));
        }
        // Nothing was installed by any rejected attempt.
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
    }

    #[test]
    fn sha256_known_value() {
        let root = temp("sha");
        std::fs::write(root.join("f"), "abc").unwrap();
        assert_eq!(
            sha256_file(&root.join("f")).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
