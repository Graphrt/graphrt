//! The scan report and its three renderings: JSON (the stable record), markdown (for a pull request comment)
//! and text (for a terminal).
//!
//! Findings carry text that comes from the archive (file names, strings of the code). The markdown and text
//! renderings strip control characters, and the markdown one also escapes what GitHub would turn into a link,
//! a mention, a tag or a table cell.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::capability::{Added, Capabilities};
use crate::finding::{Class, Finding};
use crate::options::Profile;

/// The version of the report layout.
pub const REPORT_SCHEMA: u32 = 1;
/// The version of the rule set, written in every report so a decision can be tied to the rules that made it.
pub const RULESET: &str = "plugin-scan/1";

/// What the findings add up to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// At least one `block` finding.
    Reject,
    /// A `review` finding, or the scan could not look at everything: a human decides.
    Review,
    /// Nothing but `info`.
    Clean,
}

impl Verdict {
    /// The name used in reports.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reject => "reject",
            Self::Review => "review",
            Self::Clean => "clean",
        }
    }
}

/// Sizes of what was scanned.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    /// Bytes of the archive.
    pub archive_bytes: u64,
    /// Bytes after inflating (as far as it was read).
    pub unpacked_bytes: u64,
    /// Entries (files and directories) read.
    pub entries: usize,
    /// Regular files read.
    pub files: usize,
    /// JavaScript files the code rules read.
    pub source_files: usize,
}

/// How the scan read a file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileClass {
    /// JavaScript or TypeScript (or a file the code loads, whatever its name) read by the code rules.
    Source,
    /// JSON that was checked to parse.
    Json,
    /// An image, a font, a document or text whose form was checked.
    Data,
    /// An executable or other binary found by its magic bytes.
    Binary,
    /// A kind of file the scan does not read.
    #[default]
    Other,
}

/// One file of the archive, as the scan saw it: what the file is, and which findings are about it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReport {
    /// The path inside the plugin directory.
    pub path: String,
    /// sha256 of the bytes of the file, lower case hex.
    pub sha256: String,
    /// Bytes of the file.
    #[serde(default)]
    pub bytes: u64,
    /// How the scan read it.
    #[serde(default)]
    pub class: FileClass,
    /// Indices into [`Report::findings`] of the findings whose `file` is this path.
    #[serde(default)]
    pub findings: Vec<usize>,
    /// For the manifest and for a `package.json`: each top level field and the sha256 of its value (as JSON with the
    /// keys in order), so that two versions can be told apart field by field. `None` for any other file, and for one
    /// that is not a JSON object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<std::collections::BTreeMap<String, String>>,
    /// For the manifest and a `package.json`: the `version` when it is a string (a version of any other kind is `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// For a plain document (a README, a CHANGELOG, a LICENSE): the registered domains and addresses its text names, in
    /// URLs and as bare host names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domains: Vec<String>,
    /// The file is not code and nothing can name it as code: no string of the plugin names it, no import loads it, and
    /// no file of the plugin can load code that is not written in it. Only then can a change to a document be told
    /// apart from a change to something that runs.
    #[serde(default, skip_serializing_if = "is_false")]
    pub inert: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// The result of a scan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// [`REPORT_SCHEMA`].
    pub schema: u32,
    /// [`RULESET`].
    pub ruleset: String,
    /// The profile the rules ran with.
    pub profile: Profile,
    /// sha256 of the archive bytes, lower case hex.
    pub sha256: String,
    /// The plugin name from the manifest, when it could be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// The plugin version from the manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The outcome.
    pub verdict: Verdict,
    /// Every part of the archive was read and understood. A scan that is not complete is never `clean`.
    pub complete: bool,
    /// Findings, `block` first.
    pub findings: Vec<Finding>,
    /// What the plugin can do.
    #[serde(default)]
    pub capabilities: Capabilities,
    /// A baseline was given, so `permissions_added` is meaningful (an empty list then means nothing was added).
    #[serde(default)]
    pub baseline_compared: bool,
    /// What the new version can do that the baseline could not.
    #[serde(default)]
    pub permissions_added: Vec<Added>,
    /// Sizes.
    #[serde(default)]
    pub stats: Stats,
    /// One entry per file of the archive, by path. Empty when the archive could not be read, and in a report made
    /// before this field existed (see [`crate::compare`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileReport>,
}

impl Report {
    /// The findings of one class.
    pub fn of_class(&self, class: Class) -> impl Iterator<Item = &Finding> {
        self.findings.iter().filter(move |finding| finding.class == class)
    }

    /// The report as pretty JSON.
    ///
    /// # Errors
    /// Serialization cannot fail for this type; the error is only there for the API of `serde_json`.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// The report for a terminal.
    #[must_use]
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let name = match (&self.plugin, &self.version) {
            (Some(name), Some(version)) => format!("{} {}", plain(name), plain(version)),
            (Some(name), None) => plain(name),
            _ => "plugin".to_owned(),
        };
        let _ = writeln!(
            out,
            "{name}: {} ({} profile, ruleset {})",
            self.verdict.as_str().to_uppercase(),
            self.profile.as_str(),
            self.ruleset
        );
        for finding in &self.findings {
            let place = location(finding);
            let _ = writeln!(
                out,
                "  {:<6} {:<26} {}{}",
                finding.class.as_str(),
                finding.code,
                place,
                plain(&finding.message)
            );
        }
        if !self.complete {
            let _ = writeln!(out, "  note   the scan could not read everything, so it never says clean");
        }
        if self.baseline_compared {
            if self.permissions_added.is_empty() {
                let _ = writeln!(out, "  permissions: nothing added since the baseline");
            }
            for added in &self.permissions_added {
                let _ = writeln!(out, "  added  {}: {}", added.group, plain(&added.item));
            }
        }
        let _ = writeln!(
            out,
            "  {} files, {} bytes unpacked, sha256 {}",
            self.stats.files, self.stats.unpacked_bytes, self.sha256
        );
        out
    }

    /// The report as markdown for a pull request.
    #[must_use]
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        let title = match (&self.plugin, &self.version) {
            (Some(name), Some(version)) => format!("{} {}", md(name), md(version)),
            (Some(name), None) => md(name),
            _ => "plugin".to_owned(),
        };
        let _ = writeln!(out, "## Plugin scan: {title}\n");
        let _ = writeln!(
            out,
            "**Verdict: {}** ({} profile, ruleset `{}`, {} files, sha256 `{}`)\n",
            self.verdict.as_str(),
            self.profile.as_str(),
            self.ruleset,
            self.stats.files,
            self.sha256
        );
        if !self.complete {
            let _ = writeln!(out, "The scan could not read everything, so it never says clean.\n");
        }
        if self.findings.is_empty() {
            let _ = writeln!(out, "No findings.\n");
        } else {
            let _ = writeln!(out, "| Class | Code | Where | What |\n|---|---|---|---|");
            for finding in &self.findings {
                let place = location(finding);
                let _ = writeln!(
                    out,
                    "| {} | `{}` | {} | {} |",
                    finding.class.as_str(),
                    finding.code,
                    md(place.trim_end_matches(": ")),
                    md(&finding.message)
                );
            }
            out.push('\n');
        }
        let capabilities = &self.capabilities;
        let _ = writeln!(out, "### What the code can do\n");
        let _ = writeln!(
            out,
            "- Declared: network {}, secrets {}, env {}",
            capabilities.manifest.network,
            capabilities.manifest.secrets,
            list(capabilities.manifest.env.iter())
        );
        let _ = writeln!(out, "- Seen in the code: {}", list(capabilities.observed.iter()));
        let _ = writeln!(out, "- Domains named: {}", list(capabilities.domains.iter()));
        let _ = writeln!(out, "- Direct dependencies: {}", list(capabilities.dependencies.direct.keys()));
        if self.baseline_compared {
            if self.permissions_added.is_empty() {
                let _ = writeln!(out, "\nNothing added since the last published version.");
            } else {
                let _ = writeln!(out, "\n### Added since the last published version\n");
                for added in &self.permissions_added {
                    let _ = writeln!(out, "- {}: {}", added.group, md(&added.item));
                }
            }
        }
        out
    }
}

fn location(finding: &Finding) -> String {
    match (&finding.file, finding.line) {
        (Some(file), Some(line)) => format!("{}:{line}: ", plain(file)),
        (Some(file), None) => format!("{}: ", plain(file)),
        _ => String::new(),
    }
}

fn list<'a>(items: impl Iterator<Item = &'a String>) -> String {
    let items: Vec<String> = items.map(|item| format!("`{}`", md(item))).collect();
    if items.is_empty() { "none".to_owned() } else { items.join(", ") }
}

/// Text without control, bidi and zero width characters (a terminal would act on them, and a bidi override
/// makes a file name read backwards in a comment).
fn plain(text: &str) -> String {
    text.chars().map(|ch| if crate::manifest::unsafe_text_char_no_markup(ch) { '?' } else { ch }).collect()
}

/// Text that is safe inside a markdown table cell or a list item: no tags, mentions, links, backticks,
/// pipes or line breaks.
fn md(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in plain(text).chars() {
        match ch {
            '|' => out.push_str("\\|"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '@' => out.push_str("&#64;"),
            '`' => out.push('\''),
            '[' | ']' | '(' | ')' | '*' | '_' | '#' | '!' | '~' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    // `://` would make a link of an address that came from the archive.
    out.replace("://", ":&#47;&#47;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_only_grows_older_ones_still_read_and_unknown_fields_are_ignored() {
        let report = crate::scan(b"not an archive", &crate::Options::default());
        let mut value = serde_json::to_value(&report).unwrap();
        let object = value.as_object_mut().unwrap();
        // A report written before `commands` existed, and one written by a later version.
        object["capabilities"].as_object_mut().unwrap().remove("commands");
        object.remove("permissions_added");
        object.insert("files".to_owned(), serde_json::json!([{"path": "plugin.mjs", "sha256": "00", "findings": [0]}]));
        let read: Report = serde_json::from_value(value).unwrap();
        assert_eq!(read.verdict, report.verdict);
        assert!(read.capabilities.commands.is_empty() && read.permissions_added.is_empty());
    }

    #[test]
    fn markdown_neutralises_what_an_archive_can_put_in_a_message() {
        let evil = "x | <img src=x> @owner [a](http://e) `c`\u{1b}[31m \u{202e}gnp https://evil.example/x";
        let cleaned = md(evil);
        for bad in ['|', '<', '>', '`', '\u{1b}'] {
            assert!(!cleaned.replace("\\|", "").contains(bad), "{bad:?} in {cleaned}");
        }
        assert!(!cleaned.contains("@owner"));
        assert!(!cleaned.contains("://") && !cleaned.contains('\u{202e}'));
        assert!(!cleaned.contains("[a](http"));
    }

    #[test]
    fn text_has_no_control_characters() {
        assert_eq!(plain("a\u{1b}[2Jb\n"), "a?[2Jb?");
    }
}
