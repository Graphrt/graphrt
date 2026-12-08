//! The automatic path (design 4.2): whether a new version of a plugin may be published without a person reading it
//! again, decided by setting its report against the report of the last version a person approved.
//!
//! `compare` answers one narrow question: does this update change nothing but code that was proven to be in the safe
//! subset the scan understands, and version numbers? It does not say the plugin is safe, and it does not look at what
//! the code does with the files that did not change.
//!
//! The rule is a list of what may change, the same posture as the code rules. Every file that changed, is new or was
//! removed has to be in one of four classes, and anything else is not eligible, with the reason said per file:
//!
//! 1. A source file that read clean (no finding above `info`), and the capabilities, domains, commands and
//!    dependencies of the new version are each a subset of the approved version's. Only in a plugin without a dynamic
//!    sink: where code takes a command, a destination, a path or a module from a value that is not a literal, a
//!    constant in any file can fill it, and a change to any source file is not eligible (`SAFE_FINDING_CODES`).
//! 2. The manifest, compared field by field: only `version` may change, to a strict semantic version that is higher.
//! 3. A `package.json`, compared field by field: only `version` may change, the same way.
//! 4. A plain document of a closed list (`README`, `CHANGELOG`, `LICENSE` at the root, as `md`, `txt` or without
//!    extension) that no string of the code names, nothing can load and no code can read from a path that is not a
//!    literal, whose text holds no hidden character and no phrase aimed at the model, and that names no host that
//!    the approved version did not name.
//!
//! Everything else is not eligible: a lockfile that changed in any way, JSON, YAML, text, data, `wasm`, binaries, a file
//! that was removed, a file whose class is not the one it had. A file with the same sha256 and the same class
//! inherits the approval, and so do the findings it had then. The report of the approved version is checked before
//! it is trusted: known layout and rules, not older than the minimum, complete, not rejected, the sha256 of its
//! archive is the one the caller has, and its findings and file records agree.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::capability::{Added, added};
use crate::finding::{Class, Finding};
use crate::manifest::{MANIFEST_FILE, Semver};
use crate::report::{FileClass, FileReport, REPORT_SCHEMA, RULESET, Report, Verdict};

/// The oldest report layout an approved report may have.
pub const MIN_APPROVED_SCHEMA: u32 = 1;
/// The oldest rule set (`plugin-scan/N`) an approved report may have been made with. A report made with rules older
/// than this was made by a scan that read less than the one of today.
pub const MIN_APPROVED_RULESET: u32 = 1;

/// The answer of [`compare`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comparison {
    /// The new version may take the automatic path.
    pub eligible: bool,
    /// Why it may not, one sentence each, naming the file. Empty when it may.
    pub reasons: Vec<String>,
    /// Files with the same sha256 and class as in the approved version.
    pub inherited: Vec<String>,
    /// Files of both versions whose sha256 differs.
    pub changed: Vec<String>,
    /// Files the approved version does not have.
    pub new_files: Vec<String>,
    /// Files the approved version has and the new one does not.
    pub removed: Vec<String>,
    /// The capabilities the new version has and the approved one did not.
    pub added: Vec<Added>,
}

/// The codes of findings that are not a dynamic sink: what the plugin does with a command, a destination, a path, a
/// module or a piece of code that is not written in it. A report with any other finding above `info`, in any file, is
/// the report of a plugin with a dynamic sink, and no source file of it may change on the automatic path. The list is
/// the safe one: a code that is not on it (a new code included) counts as a sink.
pub const SAFE_FINDING_CODES: &[&str] = &[
    "code.env_enum",
    "code.fs_outside",
    "perm.undeclared_env",
    "perm.undeclared_network",
    "perm.unused_secrets",
    "perm.unused_files",
    "perm.write_outside",
    "secret.generic",
    "manifest.hidden_text",
    "manifest.injection",
    "manifest.markup",
];

/// What may change in a file.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Allowed {
    Source,
    Manifest,
    PackageJson,
    Document,
}

/// Sets the report of a new version against the report of the last version a person approved. `approved_sha256` is the
/// sha256 of the archive of that version as the caller holds it (the registry): the report has to be about that archive.
#[must_use]
pub fn compare(approved: &Report, approved_sha256: &str, new: &Report) -> Comparison {
    let mut out = Comparison::default();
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

    let sink = dynamic_sink(approved).or_else(|| dynamic_sink(new));
    out.added = added(&approved.capabilities, &new.capabilities);
    if !out.added.is_empty() {
        let list: Vec<String> = out.added.iter().map(|item| format!("{} {}", item.group, item.item)).collect();
        out.reasons.push(format!("the new version adds capabilities: {}", list.join(", ")));
    }

    let old_files: BTreeMap<&str, &FileReport> = approved.files.iter().map(|file| (file.path.as_str(), file)).collect();
    let new_paths: BTreeSet<&str> = new.files.iter().map(|file| file.path.as_str()).collect();
    for file in &approved.files {
        if !new_paths.contains(file.path.as_str()) {
            out.removed.push(file.path.clone());
            out.reasons.push(format!("`{}` was removed, and a removed file is not a change that is read", file.path));
        }
    }

    for file in &new.files {
        let own = findings_of(new, file);
        let Some(old) = old_files.get(file.path.as_str()) else {
            out.new_files.push(file.path.clone());
            judge_changed(
                &Judged { file, old: None, own: &own, seen: &[], what: "is new", sink: sink.as_deref() },
                approved,
                &mut out.reasons,
            );
            continue;
        };
        let seen = findings_of(approved, old);
        if old.class != file.class {
            out.changed.push(file.path.clone());
            out.reasons.push(format!(
                "`{}` is read as {:?} now and was read as {:?}: a file that is not read the same way is not the file a person saw",
                file.path, file.class, old.class
            ));
        } else if old.sha256 == file.sha256 {
            out.inherited.push(file.path.clone());
            // What the person saw of this file is inherited, and nothing else.
            for finding in own.iter().filter(|finding| finding.class != Class::Info) {
                if !seen.iter().any(|before| same_finding(before, finding)) {
                    out.reasons.push(format!(
                        "`{}` did not change but has a finding the approved version did not have (`{}`)",
                        file.path, finding.code
                    ));
                }
            }
        } else {
            out.changed.push(file.path.clone());
            judge_changed(
                &Judged { file, old: Some(old), own: &own, seen: &seen, what: "changed", sink: sink.as_deref() },
                approved,
                &mut out.reasons,
            );
        }
    }

    // Findings that are not about a file of the archive (the layout, the lockfile, the manifest against the code, a
    // capability the baseline lacks): only the ones the approved report had.
    let known_paths: BTreeSet<&str> = new_paths;
    let approved_paths: BTreeSet<&str> = old_files.keys().copied().collect();
    for finding in new.findings.iter().filter(|finding| finding.class != Class::Info) {
        if finding.file.as_deref().is_some_and(|path| known_paths.contains(path)) {
            continue;
        }
        let seen = approved.findings.iter().any(|before| {
            let before_file = before.file.as_deref().is_some_and(|path| approved_paths.contains(path));
            !before_file && same_finding(before, finding)
        });
        if !seen {
            out.reasons
                .push(format!("a finding that is not about a file (`{}`) is not in the approved report", finding.code));
        }
    }

    out.reasons.sort();
    out.reasons.dedup();
    out.eligible = out.reasons.is_empty();
    out
}

/// A file that changed or is new, with what is known of it.
struct Judged<'a> {
    file: &'a FileReport,
    old: Option<&'a FileReport>,
    own: &'a [&'a Finding],
    seen: &'a [&'a Finding],
    what: &'a str,
    /// The code of a finding that makes the plugin one with a dynamic sink.
    sink: Option<&'a str>,
}

/// The code of the first finding above `info` that is not on the safe list.
fn dynamic_sink(report: &Report) -> Option<String> {
    report
        .findings
        .iter()
        .find(|finding| finding.class != Class::Info && !SAFE_FINDING_CODES.contains(&finding.code.as_str()))
        .map(|finding| finding.code.clone())
}

/// A file that changed or is new has to be one of the classes that may change.
fn judge_changed(judged: &Judged<'_>, approved: &Report, reasons: &mut Vec<String>) {
    let Judged { file, old, own, seen, what, sink } = *judged;
    let path = &file.path;
    let Some(allowed) = allowed_class(file) else {
        reasons.push(format!(
            "`{path}` {what} and is not code that was proven safe, a manifest, a `package.json` or a plain document ({:?}): only those can change",
            file.class
        ));
        return;
    };
    match allowed {
        Allowed::Source => {
            if let Some(finding) = own.iter().find(|finding| finding.class != Class::Info) {
                reasons.push(format!("`{path}` {what} and has a finding (`{}`)", finding.code));
            }
            if let Some(code) = sink {
                reasons.push(format!(
                    "`{path}` {what} in a plugin with a dynamic sink (`{code}`): a change to any source file can fill it"
                ));
            }
        }
        Allowed::Document => {
            if let Some(finding) = own.iter().find(|finding| finding.class != Class::Info) {
                reasons.push(format!("`{path}` {what} and has a finding (`{}`)", finding.code));
            }
            if !file.inert || old.is_some_and(|old| !old.inert) {
                reasons.push(format!(
                    "`{path}` {what} and code can read it: a file is read from a path that is not a literal"
                ));
            }
            let known: BTreeSet<&str> = approved
                .capabilities
                .domains
                .iter()
                .map(String::as_str)
                .chain(approved.files.iter().flat_map(|file| file.domains.iter().map(String::as_str)))
                .collect();
            for domain in &file.domains {
                if !known.contains(domain.as_str()) {
                    reasons
                        .push(format!("`{path}` {what} and names `{domain}`, which the approved version did not name"));
                }
            }
        }
        Allowed::Manifest | Allowed::PackageJson => {
            // Only the field `version` may differ, and the findings the file had are the ones a person saw.
            fields_differ(file, old, reasons);
            for finding in own.iter().filter(|finding| finding.class != Class::Info) {
                if !seen.iter().any(|before| same_finding(before, finding)) {
                    reasons.push(format!(
                        "`{path}` {what} and has a finding the approved version did not have (`{}`)",
                        finding.code
                    ));
                }
            }
        }
    }
}

/// The fields of a manifest or `package.json` that changed, other than `version`.
fn fields_differ(file: &FileReport, old: Option<&FileReport>, reasons: &mut Vec<String>) {
    let path = &file.path;
    let (Some(new_fields), Some(old_fields)) = (file.fields.as_ref(), old.and_then(|old| old.fields.as_ref())) else {
        reasons.push(format!(
            "`{path}` {} and cannot be compared field by field",
            if old.is_some() { "changed" } else { "is new" }
        ));
        return;
    };
    let keys: BTreeSet<&String> = new_fields.keys().chain(old_fields.keys()).collect();
    for key in keys {
        if key == "version" {
            if new_fields.get(key) != old_fields.get(key) {
                version_must_rise(file, old, reasons);
            }
            continue;
        }
        if new_fields.get(key) != old_fields.get(key) {
            reasons.push(format!("`{path}` changed its field `{key}`: only `version` may change"));
        }
    }
}

/// The version of a manifest or `package.json` that changed is a strict semantic version, and higher.
fn version_must_rise(file: &FileReport, old: Option<&FileReport>, reasons: &mut Vec<String>) {
    let path = &file.path;
    let new_version = file.version.as_deref().and_then(|text| Semver::parse(text).map(|parsed| (text, parsed)));
    let old_version = old.and_then(|old| old.version.as_deref()).and_then(Semver::parse);
    match (new_version, old_version) {
        (None, _) => reasons.push(format!(
            "`{path}` has a `version` that is not a strict semantic version (digits, at most 64 ASCII characters)"
        )),
        (Some(_), None) => reasons.push(format!("`{path}` had a `version` that was not a strict semantic version")),
        (Some((text, new_version)), Some(old_version)) => {
            if new_version.precedence(&old_version) != std::cmp::Ordering::Greater {
                reasons.push(format!("`{path}` has a `version` (`{text}`) that does not rise"));
            }
        }
    }
}

/// The class of change a file may have, or `None` when no change to it is read.
fn allowed_class(file: &FileReport) -> Option<Allowed> {
    let name = file.path.rsplit('/').next().unwrap_or(&file.path);
    if file.path == MANIFEST_FILE {
        return Some(Allowed::Manifest);
    }
    if name == "package.json" {
        return Some(Allowed::PackageJson);
    }
    match file.class {
        FileClass::Source => Some(Allowed::Source),
        FileClass::Data if file.inert && is_document(&file.path) => Some(Allowed::Document),
        _ => None,
    }
}

/// The closed list of plain documents: `README`, `CHANGELOG` and `LICENSE` at the root, as `md`, `txt` or without an
/// extension.
pub(crate) fn is_document(path: &str) -> bool {
    if path.contains('/') {
        return false;
    }
    let (stem, extension) = path.rsplit_once('.').map_or((path, ""), |(stem, extension)| (stem, extension));
    matches!(stem.to_ascii_uppercase().as_str(), "README" | "CHANGELOG" | "LICENSE")
        && matches!(extension.to_ascii_lowercase().as_str(), "" | "md" | "txt")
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

/// The findings of the report that a file record points to.
fn findings_of<'a>(report: &'a Report, file: &FileReport) -> Vec<&'a Finding> {
    file.findings.iter().filter_map(|index| report.findings.get(*index)).collect()
}

/// The same finding: the same rule, class and place, with the same words.
fn same_finding(left: &Finding, right: &Finding) -> bool {
    left.code == right.code
        && left.class == right.class
        && left.file == right.file
        && left.line == right.line
        && left.message == right.message
}
