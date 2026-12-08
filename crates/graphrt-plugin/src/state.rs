//! What graphrt itself knows about an installed plugin, kept outside the plugin's folder.
//!
//! A plugin runs with the rights of its user and writes in its own folder, so nothing in that folder can be what
//! decides whether the plugin is loaded: a plugin could make the write fail (a directory where the file goes, a read
//! only folder), point it at another file (a symlink), or rewrite its own manifest. Next to the install directory
//! (`~/.graphrt/plugins`) graphrt keeps its own directory, `~/.graphrt/plugins-state/`, with one file per plugin folder
//! (`<folder>.json`), and [`crate::discover`] decides from that file.
//!
//! ```json
//! {
//!   "schema": "graphrt.plugin-state/1",
//!   "install": {
//!     "name": "acme", "version": "1.2.0", "sha256": "<tarball>", "source": "marketplace",
//!     "origin": "https://plugins.graphrt.com", "time": "2026-12-02T00:00:00Z"
//!   },
//!   "disabled": {
//!     "class": "malware", "source": "auto", "version": "1.2.0", "head_seq": 7,
//!     "time": "2026-12-02T00:00:00Z", "quarantined_to": "/home/me/.graphrt/plugins-quarantine/acme-1.2.0-1796169600"
//!   }
//! }
//! ```
//!
//! `install` is what graphrt installed (`source`: `marketplace`, `catalog` for the static index, `local` for a folder or
//! a git checkout, `unrecorded` for a plugin installed before this file existed and seen for the first time). The
//! identity of the installed version is this record, never the manifest in the folder. `disabled` is why the plugin is
//! not loaded (`source`: `auto` for a rule, `user` for a person). Every write is a new file renamed over the old one, and
//! nothing follows a symlink.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::discover::DisabledMarker;

/// The suffix of the directory next to an install directory (`plugins`) that holds the state files (`plugins-state`).
pub const STATE_DIR_SUFFIX: &str = "-state";
/// The suffix of the directory next to an install directory (`plugins`) that a plugin disabled by a rule is moved to
/// (`plugins-quarantine`).
pub const QUARANTINE_DIR_SUFFIX: &str = "-quarantine";
const SCHEMA: &str = "graphrt.plugin-state/1";
const MAX_STATE_BYTES: u64 = 64 * 1024;

/// Where an installed plugin came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallSource {
    /// The plugin marketplace (a signed head).
    Marketplace,
    /// The static signed catalog index.
    Catalog,
    /// A folder or a git checkout: the marketplace does not yank it.
    Local,
    /// Installed before this record existed; identified by its manifest the first time graphrt saw it.
    Unrecorded,
    /// Something a later graphrt wrote: treated like a marketplace install.
    #[serde(other)]
    Other,
}

/// What graphrt installed into a folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRecord {
    /// The plugin name.
    pub name: String,
    /// The installed version.
    pub version: String,
    /// The tarball's sha256 (hex), when there was a tarball.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Where it came from.
    pub source: InstallSource,
    /// The marketplace URL or index location, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// When, UTC, `YYYY-MM-DDTHH:MM:SSZ`.
    #[serde(default)]
    pub time: String,
}

impl InstallRecord {
    /// A head can yank this install (it did not come from a folder or a git checkout).
    pub fn can_be_yanked(&self) -> bool {
        self.source != InstallSource::Local
    }
}

/// The content of one state file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginRecord {
    #[serde(default)]
    schema: String,
    /// What graphrt installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<InstallRecord>,
    /// Why the plugin is not loaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled: Option<DisabledMarker>,
    /// The permissions a person approved for the installed version, which an update is compared to.
    #[cfg(feature = "sandbox")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<crate::approval::ApprovedPermissions>,
}

impl PluginRecord {
    /// There is nothing to keep in the file.
    fn is_empty(&self) -> bool {
        #[cfg(feature = "sandbox")]
        if self.approved.is_some() {
            return false;
        }
        self.install.is_none() && self.disabled.is_none()
    }
}

/// A state file as it was found.
#[derive(Debug, Clone, PartialEq)]
pub enum Stored {
    /// There is none.
    Missing,
    /// It reads.
    Record(Box<PluginRecord>),
    /// It exists and cannot be read (not a file, too large, not this shape): the plugin counts as disabled by a person.
    Unreadable(String),
}

/// The state directory that belongs to an install directory.
#[derive(Debug, Clone)]
pub struct PluginState {
    dir: PathBuf,
    quarantine: PathBuf,
}

impl PluginState {
    /// The state of the plugins in `install_dir`: directories next to it, named after it (`~/.graphrt/plugins` has
    /// `~/.graphrt/plugins-state` and `~/.graphrt/plugins-quarantine`, so two install directories never share them).
    /// `None` when it has no parent or no name.
    pub fn beside(install_dir: &Path) -> Option<Self> {
        let parent = install_dir.parent()?;
        let name = install_dir.file_name()?.to_str()?;
        Some(Self {
            dir: parent.join(format!("{name}{STATE_DIR_SUFFIX}")),
            quarantine: parent.join(format!("{name}{QUARANTINE_DIR_SUFFIX}")),
        })
    }

    /// The directory that a quarantined plugin folder is moved to.
    pub fn quarantine_dir(&self) -> &Path {
        &self.quarantine
    }

    /// The directory the state files are in.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file(&self, folder: &str) -> Option<PathBuf> {
        crate::manifest::is_valid_name(folder).then(|| self.dir.join(format!("{folder}.json")))
    }

    /// The names that have a state file.
    pub fn folders(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let mut names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter_map(|name| name.strip_suffix(".json").map(str::to_owned))
            .filter(|name| crate::manifest::is_valid_name(name))
            .collect();
        names.sort_unstable();
        names
    }

    /// The state file of the plugin in `folder`.
    pub fn read(&self, folder: &str) -> Stored {
        let Some(path) = self.file(folder) else { return Stored::Missing };
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Stored::Missing,
            Err(error) => return Stored::Unreadable(error.to_string()),
        };
        if !metadata.is_file() {
            return Stored::Unreadable("it is not a regular file".to_owned());
        }
        if metadata.len() > MAX_STATE_BYTES {
            return Stored::Unreadable("it is too large".to_owned());
        }
        match std::fs::read(&path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| serde_json::from_slice::<PluginRecord>(&bytes).map_err(|error| error.to_string()))
        {
            Ok(record) => Stored::Record(Box::new(record)),
            Err(error) => Stored::Unreadable(error),
        }
    }

    /// Writes the state file of `folder` (removes it when there is nothing in it).
    ///
    /// # Errors
    /// The file cannot be written, or `folder` is not a plugin name.
    pub fn write(&self, folder: &str, record: &PluginRecord) -> std::io::Result<()> {
        let path = self
            .file(folder)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a plugin folder name"))?;
        if record.is_empty() {
            return match std::fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        let mut record = record.clone();
        SCHEMA.clone_into(&mut record.schema);
        let bytes = serde_json::to_vec_pretty(&record).map_err(std::io::Error::other)?;
        write_file_atomically(&path, &bytes)
    }

    /// Records what graphrt installed into `folder`. A disabled state of a person stays; one of a rule does not (a new
    /// install is a new version to judge).
    ///
    /// # Errors
    /// As [`Self::write`].
    pub fn record_install(&self, folder: &str, install: InstallRecord) -> std::io::Result<()> {
        let mut record = self.read_or_default(folder);
        record.install = Some(install);
        record.disabled = record.disabled.filter(|marker| marker.source == crate::discover::MarkerSource::User);
        self.write(folder, &record)
    }

    /// Records the permissions a person approved for the plugin in `folder`: an update is compared to them.
    ///
    /// # Errors
    /// As [`Self::write`].
    #[cfg(feature = "sandbox")]
    pub fn record_approval(&self, folder: &str, approved: crate::approval::ApprovedPermissions) -> std::io::Result<()> {
        let mut record = self.read_or_default(folder);
        record.approved = Some(approved);
        self.write(folder, &record)
    }

    /// Forgets the permissions approved for the plugin in `folder` (it was removed).
    ///
    /// # Errors
    /// As [`Self::write`].
    #[cfg(feature = "sandbox")]
    pub fn forget_approval(&self, folder: &str) -> std::io::Result<()> {
        match self.read(folder) {
            Stored::Missing | Stored::Unreadable(_) => Ok(()),
            Stored::Record(record) => {
                let mut record = *record;
                record.approved = None;
                self.write(folder, &record)
            }
        }
    }

    /// The permissions approved for the plugin in `folder`, if a person approved any.
    #[cfg(feature = "sandbox")]
    pub fn approved(&self, folder: &str) -> Option<crate::approval::ApprovedPermissions> {
        match self.read(folder) {
            Stored::Record(record) => record.approved,
            Stored::Missing | Stored::Unreadable(_) => None,
        }
    }

    /// Forgets what was installed into `folder` (another install replaced it, or it was removed): the install record
    /// goes, and so does a disabled state of a rule, a disabled state of a person stays.
    ///
    /// # Errors
    /// As [`Self::write`].
    pub fn forget_install(&self, folder: &str) -> std::io::Result<()> {
        match self.read(folder) {
            Stored::Missing | Stored::Unreadable(_) => Ok(()),
            Stored::Record(record) => {
                let mut record = *record;
                record.install = None;
                record.disabled = record.disabled.filter(|marker| marker.source == crate::discover::MarkerSource::User);
                self.write(folder, &record)
            }
        }
    }

    /// The record of `folder`, empty when there is none or it cannot be read (a caller that must not overwrite an
    /// unreadable file reads it with [`Self::read`]).
    pub fn read_or_default(&self, folder: &str) -> PluginRecord {
        match self.read(folder) {
            Stored::Record(record) => *record,
            Stored::Missing | Stored::Unreadable(_) => PluginRecord::default(),
        }
    }

    /// Moves the folder of a plugin out of the plugin search path, into the quarantine directory, and returns where it is.
    ///
    /// # Errors
    /// The folder cannot be renamed (in use on Windows, another file system, no right to write): a plugin that is
    /// disabled stays disabled, quarantine is the second layer.
    pub fn quarantine(&self, folder: &Path, name: &str, version: &str, now_unix: i64) -> std::io::Result<PathBuf> {
        create_private_dir(&self.quarantine)?;
        let version: String = version
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+') { c } else { '_' })
            .take(64)
            .collect();
        for attempt in 0_u32..1000 {
            let suffix = if attempt == 0 { String::new() } else { format!("-{attempt}") };
            let target = self.quarantine.join(format!("{name}-{version}-{now_unix}{suffix}"));
            if std::fs::symlink_metadata(&target).is_ok() {
                continue;
            }
            std::fs::rename(folder, &target)?;
            return Ok(target);
        }
        Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "no free name in the quarantine directory"))
    }

    /// Moves a quarantined folder back to `to`.
    ///
    /// # Errors
    /// `from` is not in the quarantine directory, `to` exists, or the rename fails.
    pub fn restore(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        if from.parent() != Some(self.quarantine.as_path()) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not in the quarantine directory"));
        }
        if std::fs::symlink_metadata(to).is_ok() {
            return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "the plugin folder exists again"));
        }
        std::fs::rename(from, to)
    }
}

/// Writes `bytes` to `path` as a new file (owner only, never an existing file or a symlink, so nothing is followed)
/// that is then renamed over `path`: a reader sees the old content or the new one. The parent directory is made.
///
/// # Errors
/// The directory or the file cannot be made or written.
pub fn write_file_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|name| name.to_str())) else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a file path"));
    };
    create_private_dir(dir)?;
    let temporary = dir.join(unique_name(name));
    let written = open_new(&temporary).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    written.and_then(|()| std::fs::rename(&temporary, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}

/// A file name no other writer uses (process, time and a counter), hidden and not `*.json`.
fn unique_name(folder: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    format!(".{folder}.{}.{nanos}.{}.tmp", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// A file that did not exist (`create_new`: an existing file, a symlink included, is an error, never followed), owner only.
fn open_new(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}
