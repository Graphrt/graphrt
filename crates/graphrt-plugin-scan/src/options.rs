//! What a scan is asked to do: the profile, the limits on untrusted input and the baseline to compare with.

use serde::{Deserialize, Serialize};

use crate::capability::Capabilities;

/// Which set of rules applies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Profile {
    /// A third party submission: the community manifest rules (Node process plugins only) and the text limits.
    #[default]
    Publish,
    /// A plugin of the Graphrt/graphrt-plugins repository, reviewed by a pull request: any runtime.
    FirstParty,
    /// The tree a build produced, `node_modules` included: the code rules also read the dependencies.
    BuiltTree,
}

impl Profile {
    /// The kebab case name used on the command line and in reports.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Publish => "publish",
            Self::FirstParty => "first-party",
            Self::BuiltTree => "built-tree",
        }
    }

    pub(crate) fn community_rules(self) -> bool {
        !matches!(self, Self::FirstParty)
    }
}

/// Bounds on untrusted input. Every one is enforced while reading, before the data is held in memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Size of the compressed archive.
    pub max_archive_bytes: u64,
    /// Total bytes after inflating.
    pub max_unpacked_bytes: u64,
    /// Inflated bytes per compressed byte; checked once more than [`Limits::ratio_floor_bytes`] is inflated.
    pub max_ratio: u64,
    /// Below this many inflated bytes the ratio is not judged (a tiny archive of zeros compresses hugely).
    pub ratio_floor_bytes: u64,
    /// Entries (files, directories).
    pub max_entries: usize,
    /// Directory depth of a path.
    pub max_depth: usize,
    /// Bytes of one file.
    pub max_file_bytes: u64,
    /// Bytes of a path.
    pub max_path_bytes: usize,
    /// Bytes of one source file the code rules read. A bigger one is reported and not read. The parser needs
    /// stack in proportion to what it reads, so this stays small (the biggest official plugin file is 44 KiB).
    pub max_source_bytes: u64,
    /// Syntax tree nodes the code rules may visit in all the files of one scan. The parser is linear, but a
    /// hostile file can make a rule read some subtrees again and again. When the work is spent the file being read is
    /// reported and left, so is every file after it, and the scan is not complete.
    pub max_ast_nodes: u64,
    /// Milliseconds one scan may take, a second bound for the same thing (the work above is the deterministic one).
    pub max_scan_millis: u64,
    /// Distinct host names (and addresses) the code of one scan may name. More is `scan.budget`, review, and the
    /// scan is not complete: the names are held in memory and written to the report.
    pub max_domains: u64,
    /// Distinct environment variable names one scan keeps.
    pub max_env_names: u64,
    /// Distinct program names one scan keeps.
    pub max_commands: u64,
    /// Strings of the code one scan keeps to find out which files the code names.
    pub max_mentions: u64,
    /// Bytes of the manifest. It is read into a tree of values that takes about 40 times as much memory.
    pub max_manifest_bytes: u64,
    /// Bytes of `package.json` (read into a tree of values as well).
    pub max_package_json_bytes: u64,
    /// Bytes of `package-lock.json`. Only the fields the rules need are kept, so it can be larger.
    pub max_lockfile_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_archive_bytes: 64 * 1024 * 1024,
            max_unpacked_bytes: 256 * 1024 * 1024,
            max_ratio: 100,
            ratio_floor_bytes: 1024 * 1024,
            max_entries: 10_000,
            max_depth: 12,
            max_file_bytes: 32 * 1024 * 1024,
            max_path_bytes: 512,
            max_source_bytes: 256 * 1024,
            max_ast_nodes: 300_000_000,
            max_scan_millis: 90_000,
            max_domains: 10_000,
            max_env_names: 2_000,
            max_commands: 500,
            max_mentions: 500_000,
            max_manifest_bytes: 512 * 1024,
            max_package_json_bytes: 512 * 1024,
            max_lockfile_bytes: 16 * 1024 * 1024,
        }
    }
}

/// A scan request. The archive bytes are the only input; nothing else is read.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// The rule set.
    pub profile: Profile,
    /// Bounds on the archive.
    pub limits: Limits,
    /// The capabilities of the last published version, to find what a new version adds (design 4.1).
    pub baseline: Option<Capabilities>,
}
