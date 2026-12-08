//! The automatic path (design 4.2) and the account of what an update changed.
//!
//! `compare(approved, approved_sha256, new)` does two things with the report of the last version a person approved and
//! the report of a new version:
//!
//! 1. It says what changed: the files that are identical, changed, new and removed, the findings of each file that are
//!    new and the ones the approved version had, and the capabilities, domains, commands and dependencies the new
//!    version has and the approved one did not. That account is [`Comparison`], and its shape is stable (see
//!    `COMPARISON_SCHEMA`): a field is only added.
//! 2. It says whether the update may take the automatic path (`eligible`), and the rule for that is this and nothing
//!    else: **the update only raises the version number.** Every file of the new archive is byte for byte the file of
//!    the approved archive (same path, same sha256, same class), except that the manifest and a `package.json` may
//!    differ in the field `version` alone, and the lockfile may differ in the `version` of the root package alone, which
//!    has to be the version of the `package.json` next to it. No file is new, no file was removed. The version of the
//!    manifest changed and is higher, by the rules of semver, and a `package.json` that changed rose too. An update that
//!    changes code, data or a document is read by a person.
//!
//! The approved report is checked before it is trusted: known layout and rules, not older than the minimum, complete,
//! not rejected, the sha256 of its archive is the one the caller has, and its findings and file records agree. The
//! function does not know that the approved report was approved by a person: the caller hands it the report of a
//! version a person approved, and nothing else.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::capability::{Added, added};
use crate::finding::{Class, Finding};
use crate::manifest::{MANIFEST_FILE, Semver};
use crate::report::{FileReport, REPORT_SCHEMA, RULESET, Report, Verdict};

/// The oldest report layout an approved report may have.
pub const MIN_APPROVED_SCHEMA: u32 = 1;
/// The oldest rule set (`plugin-scan/N`) an approved report may have been made with. A report made with rules older
/// than this was made by a scan that read less than the one of today.
pub const MIN_APPROVED_RULESET: u32 = 1;
/// The layout of [`Comparison`]. It changes only when a field is removed or means something else.
pub const COMPARISON_SCHEMA: u32 = 1;

/// The findings of one file, or of no file (`path` is `None`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileFindings {
    /// The path inside the plugin directory, or `None` for findings that are about no file (the layout, the lockfile
    /// against the manifest, a capability the baseline lacks).
    pub path: Option<String>,
    /// The findings above `info`.
    pub findings: Vec<Finding>,
}

/// A version number that changed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VersionChange {
    /// The `version` of the approved manifest.
    pub from: Option<String>,
    /// The `version` of the new manifest.
    pub to: Option<String>,
}

/// The answer of [`compare`]: what the update changed, and whether it may take the automatic path. A reader of an
/// answer ignores the fields it does not know, and a field that is missing is its default (`eligible` is `false`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Comparison {
    /// [`COMPARISON_SCHEMA`].
    pub schema: u32,
    /// The update only raises the version number, and both reports can be trusted.
    pub eligible: bool,
    /// Why it may not, one sentence each, naming the file. Empty when it may.
    pub reasons: Vec<String>,
    /// Files identical in the two versions (same path, sha256 and class), by path.
    pub inherited: Vec<String>,
    /// Files of both versions that differ only in the field `version` (the manifest, a `package.json`, the root package
    /// of a lockfile).
    pub version_only: Vec<String>,
    /// Files of both versions that differ in anything else.
    pub changed: Vec<String>,
    /// Files the approved version does not have.
    pub new_files: Vec<String>,
    /// Files the approved version has and the new one does not.
    pub removed: Vec<String>,
    /// The findings above `info` of the new version that the approved version did not have, per file.
    pub findings_new: Vec<FileFindings>,
    /// The findings above `info` of the new version that the approved version had too (what a person saw), per file.
    pub findings_inherited: Vec<FileFindings>,
    /// The capabilities (including the domains, the commands and the dependencies) the new version has and the approved
    /// one did not.
    pub added: Vec<Added>,
    /// The `version` of the manifest in both, when it differs.
    pub version: Option<VersionChange>,
}

/// Sets the report of a new version against the report of the last version a person approved. `approved_sha256` is the
/// sha256 of the archive of that version as the caller holds it (the registry): the report has to be about that archive.
#[must_use]
pub fn compare(approved: &Report, approved_sha256: &str, new: &Report) -> Comparison {
    let mut out = Comparison { schema: COMPARISON_SCHEMA, ..Comparison::default() };
    check_approved(approved, approved_sha256, &mut out.reasons);
    check_new(new, &mut out.reasons);
    if approved.plugin != new.plugin || new.plugin.is_none() {
        out.reasons.push("the two reports are not about the same plugin".to_owned());
    }
    if approved.profile != new.profile {
        out.reasons.push("the two reports were made with different profiles".to_owned());
    }
    if !out.reasons.is_empty() {
        // The reports cannot be trusted or are not about the same thing: nothing is said about the files.
        out.reasons.sort();
        out.reasons.dedup();
        return out;
    }

    out.added = added(&approved.capabilities, &new.capabilities);
    if !out.added.is_empty() {
        let list: Vec<String> = out.added.iter().map(|item| format!("{} {}", item.group, item.item)).collect();
        out.reasons.push(format!("the new version adds capabilities: {}", list.join(", ")));
    }

    let old_files: BTreeMap<&str, &FileReport> = approved.files.iter().map(|file| (file.path.as_str(), file)).collect();
    let new_files: BTreeMap<&str, &FileReport> = new.files.iter().map(|file| (file.path.as_str(), file)).collect();
    for file in &approved.files {
        if !new_files.contains_key(file.path.as_str()) {
            out.removed.push(file.path.clone());
            out.reasons.push(format!("`{}` was removed: only the version number may change", file.path));
        }
    }
    for file in &new.files {
        let Some(old) = old_files.get(file.path.as_str()) else {
            out.new_files.push(file.path.clone());
            out.reasons.push(format!("`{}` is new: only the version number may change", file.path));
            continue;
        };
        if old.class != file.class {
            out.changed.push(file.path.clone());
            out.reasons.push(format!(
                "`{}` is read as {:?} now and was read as {:?}: only the version number may change",
                file.path, file.class, old.class
            ));
        } else if old.sha256 == file.sha256 {
            out.inherited.push(file.path.clone());
        } else {
            match only_the_version_differs(old, file, &new_files) {
                Ok(()) => out.version_only.push(file.path.clone()),
                Err(why) => {
                    out.changed.push(file.path.clone());
                    out.reasons.push(format!("`{}` changed: {why}", file.path));
                }
            }
        }
    }

    versions(approved, new, &mut out);
    findings(approved, new, &mut out);

    out.reasons.sort();
    out.reasons.dedup();
    out.eligible = out.reasons.is_empty();
    out
}

/// Whether the two versions of a file (the bytes differ) differ in the field `version` and nothing else: the manifest
/// and a `package.json` in that field, the lockfile in the `version` of the root package and its top level `version`,
/// which then have to be the version of the `package.json` next to it in the new archive. Whenever the bytes differ, the
/// versions of both sides have to be there, strings, strict semantic versions, and the new one higher: a version that is
/// missing or is not a string on either side is never "the same".
fn only_the_version_differs(
    old: &FileReport,
    new: &FileReport,
    new_files: &BTreeMap<&str, &FileReport>,
) -> Result<(), String> {
    let name = new.path.rsplit('/').next().unwrap_or(&new.path);
    let is_lockfile = name == "package-lock.json";
    if new.path != MANIFEST_FILE && name != "package.json" && !is_lockfile {
        return Err("only the version number may change".to_owned());
    }
    let (Some(old_fields), Some(new_fields)) = (old.fields.as_ref(), new.fields.as_ref()) else {
        return Err("it cannot be read field by field, and only the version number may change".to_owned());
    };
    let keys: BTreeSet<&String> = old_fields.keys().chain(new_fields.keys()).collect();
    if keys.into_iter().any(|key| key != "version" && old_fields.get(key) != new_fields.get(key)) {
        return Err("only the version number may change".to_owned());
    }
    rises(old.version.as_deref(), new.version.as_deref(), "`version`")?;
    if !is_lockfile {
        return Ok(());
    }
    // The root package of the lockfile follows the `package.json` next to it, and no further.
    rises(old.root_version.as_deref(), new.root_version.as_deref(), "`version` of the root package")?;
    let directory = new.path.rsplit_once('/').map_or("", |(directory, _)| directory);
    let sibling = if directory.is_empty() { "package.json".to_owned() } else { format!("{directory}/package.json") };
    let package_version = new_files.get(sibling.as_str()).and_then(|file| file.version.as_deref());
    for version in [new.version.as_deref(), new.root_version.as_deref()] {
        if package_version.is_none() || version != package_version {
            return Err("its versions are not the version of the `package.json` next to it".to_owned());
        }
    }
    Ok(())
}

/// A version that is a strict semantic version on both sides and higher in the new one. A missing version, a version
/// that is not a string and the same version are all a failure.
fn rises(from: Option<&str>, to: Option<&str>, what: &str) -> Result<(), String> {
    let (Some(from), Some(to)) = (from, to) else {
        return Err(format!("the {what} is missing or is not a string on one side"));
    };
    let (Some(from_parsed), Some(to_parsed)) = (Semver::parse(from), Semver::parse(to)) else {
        return Err(format!("the {what} is not a strict semantic version (digits, ASCII, at most 64 characters)"));
    };
    if to_parsed.precedence(&from_parsed) != std::cmp::Ordering::Greater {
        return Err(format!("the {what} (`{to}`) does not rise from `{from}`"));
    }
    Ok(())
}

/// The version of the manifest changed and is higher: an update that does not raise it is not an update.
fn versions(approved: &Report, new: &Report, out: &mut Comparison) {
    let version_of = |report: &Report| {
        report.files.iter().find(|file| file.path == MANIFEST_FILE).and_then(|file| file.version.clone())
    };
    let (old_manifest, new_manifest) = (version_of(approved), version_of(new));
    if old_manifest != new_manifest {
        out.version = Some(VersionChange { from: old_manifest.clone(), to: new_manifest.clone() });
    }
    if let Err(why) = rises(old_manifest.as_deref(), new_manifest.as_deref(), "`version` of the manifest") {
        out.reasons.push(why);
    }
}

/// The findings above `info` of the new version, set against the ones a person saw. A finding the approved report did
/// not have is not inherited, even in a file that did not change (the rules grew), and it is a reason.
fn findings(approved: &Report, new: &Report, out: &mut Comparison) {
    let old_paths: BTreeSet<&str> = approved.files.iter().map(|file| file.path.as_str()).collect();
    let new_paths: BTreeSet<&str> = new.files.iter().map(|file| file.path.as_str()).collect();
    let mut fresh: BTreeMap<Option<String>, Vec<Finding>> = BTreeMap::new();
    let mut inherited: BTreeMap<Option<String>, Vec<Finding>> = BTreeMap::new();
    for finding in new.findings.iter().filter(|finding| finding.class != Class::Info) {
        let in_new = finding.file.as_deref().is_some_and(|path| new_paths.contains(path));
        let key = if in_new { finding.file.clone() } else { None };
        let seen = approved.findings.iter().any(|before| {
            let in_old = before.file.as_deref().is_some_and(|path| old_paths.contains(path));
            let before_key = if in_old { before.file.as_ref() } else { None };
            before_key == key.as_ref() && same_finding(before, finding)
        });
        if seen {
            inherited.entry(key).or_default().push(finding.clone());
        } else {
            out.reasons.push(match &key {
                Some(path) => format!("`{path}` has a finding the approved version did not have (`{}`)", finding.code),
                None => {
                    format!("a finding that is not about a file (`{}`) is not in the approved report", finding.code)
                }
            });
            fresh.entry(key).or_default().push(finding.clone());
        }
    }
    out.findings_new = fresh.into_iter().map(|(path, findings)| FileFindings { path, findings }).collect();
    out.findings_inherited = inherited.into_iter().map(|(path, findings)| FileFindings { path, findings }).collect();
}

/// What an approved report has to be before it is trusted.
fn check_approved(approved: &Report, archive_sha256: &str, reasons: &mut Vec<String>) {
    if approved.schema < MIN_APPROVED_SCHEMA || approved.schema > REPORT_SCHEMA {
        reasons.push(format!("the approved report has a layout (schema {}) that is not known", approved.schema));
    }
    match ruleset_number(&approved.ruleset) {
        Some(number) if (MIN_APPROVED_RULESET..=ruleset_number(RULESET).unwrap_or(0)).contains(&number) => {}
        _ => reasons.push(format!(
            "the approved report was made with rules (`{}`) that are not known or too old",
            approved.ruleset
        )),
    }
    if !approved.sha256.eq_ignore_ascii_case(archive_sha256) || approved.sha256.len() != 64 {
        reasons.push("the approved report is not about the archive that was approved (the sha256 differs)".to_owned());
    }
    if !approved.complete {
        reasons.push("the scan of the approved version did not read everything".to_owned());
    }
    if approved.verdict == Verdict::Reject {
        reasons.push("the approved report is a rejection".to_owned());
    }
    if approved.files.is_empty() {
        reasons.push("the report of the approved version has no record of its files".to_owned());
    }
    if let Err(why) = consistent(approved) {
        reasons.push(format!("the approved report does not agree with itself: {why}"));
    }
}

/// What the report of a new version has to be.
fn check_new(new: &Report, reasons: &mut Vec<String>) {
    if new.schema != REPORT_SCHEMA || new.ruleset != RULESET {
        reasons.push("the report of the new version was not made by the scan of today".to_owned());
    }
    if !new.complete {
        reasons.push("the scan of the new version did not read everything".to_owned());
    }
    if new.verdict == Verdict::Reject {
        reasons.push("the new version has a finding that rejects it".to_owned());
    }
    if new.files.is_empty() {
        reasons.push("the report of the new version has no record of its files".to_owned());
    }
    if let Err(why) = consistent(new) {
        reasons.push(format!("the report of the new version does not agree with itself: {why}"));
    }
}

/// The number of `plugin-scan/N`.
fn ruleset_number(ruleset: &str) -> Option<u32> {
    ruleset.strip_prefix("plugin-scan/")?.parse().ok()
}

/// A report whose files and findings agree: each path once, each index points at a finding that is about that path, and
/// each finding that is about a file is listed by that file.
fn consistent(report: &Report) -> Result<(), String> {
    let mut paths: BTreeMap<&str, &FileReport> = BTreeMap::new();
    for file in &report.files {
        if paths.insert(file.path.as_str(), file).is_some() {
            return Err(format!("`{}` is listed twice", file.path));
        }
        if file.sha256.len() != 64 || !file.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(format!("`{}` has no sha256", file.path));
        }
        for index in &file.findings {
            match report.findings.get(*index) {
                Some(finding) if finding.file.as_deref() == Some(file.path.as_str()) => {}
                _ => return Err(format!("an index of `{}` does not point at a finding about it", file.path)),
            }
        }
    }
    for (index, finding) in report.findings.iter().enumerate() {
        if let Some(path) = finding.file.as_deref()
            && let Some(file) = paths.get(path)
            && !file.findings.contains(&index)
        {
            return Err(format!("a finding about `{path}` is not listed by the file"));
        }
    }
    Ok(())
}

/// The same finding: the same rule, class and place, with the same words.
fn same_finding(left: &Finding, right: &Finding) -> bool {
    left.code == right.code
        && left.class == right.class
        && left.file == right.file
        && left.line == right.line
        && left.message == right.message
}
