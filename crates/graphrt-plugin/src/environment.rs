//! Runtimes a process plugin declares for the host to provision (`environment`).
//!
//! A process plugin written in Python can name the interpreter version it needs
//! and a lockfile of its dependencies, so a host without Python (a distroless
//! container image) can run it:
//!
//! ```yaml
//! runtime: process
//! command: python
//! args: [-u, plugin.py]
//! environment:
//!   python: "3.12.8"
//!   lockfile: requirements.txt   # or ../../uv.lock: the project's own lockfile
//!   python_path: [../../src]     # PYTHONPATH entries, e.g. a src layout package
//! ```
//!
//! This crate only parses and validates the declaration. Preparing it (download
//! the interpreter, install the locked packages, cache both) is the job of an
//! [`EnvironmentProvider`] the host registers with
//! [`crate::PluginHost::with_environments`]: `uv_environments::UvEnvironments` (feature
//! `uv-environments`) is the one the `graphrt` CLI ships, built on `uv`. A plugin whose environment was not
//! prepared does not start.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::manifest::LoadedManifest;

/// The commands a plugin with an `environment` may run: the environment's interpreter.
pub const PYTHON_COMMANDS: &[&str] = &["python", "python3"];

/// Oldest CPython minor version accepted in `environment.python` (3.x).
pub const MIN_PYTHON_MINOR: u32 = 9;

/// A runtime a process plugin asks the host to provision before starting it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Environment {
    /// Exact CPython version, `MAJOR.MINOR.PATCH` (e.g. `3.12.8`).
    pub python: String,
    /// Dependencies, relative to the plugin directory (it may point above it, at
    /// the lockfile of the project the plugin lives in): a requirements file with
    /// a `--hash` for every package (`uv pip compile --generate-hashes`), or a
    /// `uv.lock` with its `pyproject.toml` beside it. None for a plugin that only
    /// uses the standard library.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lockfile: Option<String>,
    /// Directories put on `PYTHONPATH`, relative to the plugin directory (a
    /// `src` layout package of the project, for example). A `PYTHONPATH` in
    /// `env` wins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub python_path: Vec<String>,
}

/// The format of [`Environment::lockfile`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockfileKind {
    /// A requirements file with hashes.
    Requirements,
    /// A `uv.lock` (exported to a requirements file with hashes before installing).
    UvLock,
}

impl Environment {
    /// What kind of lockfile [`Self::lockfile`] is, from its file name.
    pub fn lockfile_kind(&self) -> Option<LockfileKind> {
        let lockfile = self.lockfile.as_deref()?;
        let name = Path::new(lockfile).file_name().and_then(|n| n.to_str()).unwrap_or_default();
        Some(if name == "uv.lock" { LockfileKind::UvLock } else { LockfileKind::Requirements })
    }

    /// Short description for listings, e.g. `python 3.12.8`.
    pub fn label(&self) -> String {
        format!("python {}", self.python)
    }

    /// Check the version pin and the lockfile path.
    pub(crate) fn validate(&self, command: &str) -> Result<(), String> {
        if !PYTHON_COMMANDS.contains(&command) {
            return Err(format!(
                "`environment` runs the provisioned Python, so `command` must be `python` or `python3` (found `{command}`)"
            ));
        }
        check_python_version(&self.python)?;
        if let Some(lockfile) = &self.lockfile {
            check_relative_path(lockfile).map_err(|e| format!("environment.lockfile `{lockfile}`: {e}"))?;
        }
        for entry in &self.python_path {
            check_relative_path(entry).map_err(|e| format!("environment.python_path `{entry}`: {e}"))?;
        }
        Ok(())
    }
}

/// `3.MINOR.PATCH` with `MINOR` >= [`MIN_PYTHON_MINOR`]: an exact pin, so two hosts
/// never resolve the same manifest to different interpreters.
fn check_python_version(version: &str) -> Result<(), String> {
    let numbers: Vec<&str> = version.split('.').collect();
    let exact = numbers.len() == 3
        && numbers.iter().all(|n| !n.is_empty() && n.len() <= 4 && n.bytes().all(|b| b.is_ascii_digit()));
    if !exact {
        return Err(format!(
            "environment.python `{}` must be an exact version `MAJOR.MINOR.PATCH`, e.g. `3.12.8`",
            version.escape_debug()
        ));
    }
    let minor: u32 = numbers.get(1).and_then(|n| n.parse().ok()).unwrap_or_default();
    if numbers.first() != Some(&"3") || minor < MIN_PYTHON_MINOR {
        return Err(format!("environment.python `{version}`: Python 3.{MIN_PYTHON_MINOR} or newer is required"));
    }
    Ok(())
}

/// A path relative to the plugin directory, with `/` separators. `..` may lead
/// to the project around the plugin (its `uv.lock`, its `src`); absolute paths
/// are refused, so the manifest means the same wherever the project is.
fn check_relative_path(path: &str) -> Result<(), String> {
    if path.is_empty() || path.contains('\\') || path.contains('\0') {
        return Err("must be a relative path with `/` separators".into());
    }
    let segments_ok = path.split('/').all(|segment| !segment.is_empty() && segment != ".");
    let relative = Path::new(path).components().all(|c| matches!(c, Component::Normal(_) | Component::ParentDir));
    if !segments_ok || !relative {
        return Err("must be relative to the plugin directory (no absolute paths, empty or `.` segments)".into());
    }
    Ok(())
}

/// The value of `PYTHONPATH` for `environment.python_path`, made absolute
/// against the plugin directory `dir`. None when it lists nothing.
pub fn python_path_value(environment: &Environment, dir: &Path) -> Option<std::ffi::OsString> {
    if environment.python_path.is_empty() {
        return None;
    }
    let entries = environment.python_path.iter().map(|entry| {
        let path = dir.join(entry);
        std::path::absolute(&path).unwrap_or(path)
    });
    std::env::join_paths(entries).ok()
}

/// Prepares the [`Environment`] of a process plugin when the plugin is added to
/// a [`crate::PluginHost`].
pub trait EnvironmentProvider: Send + Sync + std::fmt::Debug {
    /// Make the environment of `plugin` ready (download, install, verify, or find
    /// it in a cache) and return the interpreter to run instead of `command`.
    ///
    /// # Errors
    /// A message saying what failed; the host refuses to load the plugin with it.
    fn prepare(&self, plugin: &LoadedManifest, environment: &Environment) -> Result<PathBuf, String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(python: &str, lockfile: Option<&str>) -> Environment {
        Environment { python: python.into(), lockfile: lockfile.map(str::to_owned), python_path: Vec::new() }
    }

    #[test]
    fn the_python_version_is_an_exact_pin() {
        assert!(env("3.12.8", None).validate("python").is_ok());
        assert!(env("3.9.0", None).validate("python3").is_ok());
        for loose in ["3.12", "3", ">=3.11", "3.12.*", "3.12.8rc1", "2.7.18", "3.8.20", "", "3..1"] {
            assert!(env(loose, None).validate("python").is_err(), "{loose} must be refused");
        }
    }

    #[test]
    fn the_command_is_the_provisioned_interpreter() {
        let err = env("3.12.8", None).validate("uv").unwrap_err();
        assert!(err.contains("`command` must be `python`"), "{err}");
    }

    #[test]
    fn the_lockfile_and_python_path_are_relative_to_the_plugin_directory() {
        for relative in ["requirements.txt", "deps/uv.lock", "../../uv.lock"] {
            assert!(env("3.12.8", Some(relative)).validate("python").is_ok(), "{relative}");
        }
        for refused in ["/etc/passwd", "./requirements.txt", "deps\\uv.lock", ""] {
            assert!(env("3.12.8", Some(refused)).validate("python").is_err(), "{refused} must be refused");
        }
        let mut with_path = env("3.12.8", None);
        with_path.python_path = vec!["../../src".into(), "lib".into()];
        assert!(with_path.validate("python").is_ok());
        let dir = std::env::temp_dir().join("plugin");
        let value = python_path_value(&with_path, &dir).unwrap();
        let entries: Vec<PathBuf> = std::env::split_paths(&value).collect();
        assert_eq!(
            entries,
            vec![std::path::absolute(dir.join("../../src")).unwrap(), std::path::absolute(dir.join("lib")).unwrap()]
        );
        with_path.python_path = vec!["/abs/src".into()];
        assert!(with_path.validate("python").is_err());
    }

    #[test]
    fn the_lockfile_kind_comes_from_the_file_name() {
        assert_eq!(env("3.12.8", Some("deps/uv.lock")).lockfile_kind(), Some(LockfileKind::UvLock));
        assert_eq!(env("3.12.8", Some("requirements.txt")).lockfile_kind(), Some(LockfileKind::Requirements));
        assert_eq!(env("3.12.8", None).lockfile_kind(), None);
    }
}
