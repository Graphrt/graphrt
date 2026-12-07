//! The automatic path (design 4.2): whether a new version of a plugin may be published without a person reading it
//! again, decided by setting its report against the report of the last version a person approved.
//!
//! The rule is the one the report was built for:
//!
//! - A file whose sha256 is the same as in the approved version inherits the approval. The findings it has are the
//!   ones the person saw (a finding the approved report did not have, because the rules changed, is not inherited).
//! - Every file that changed or is new has to read clean: no finding above `info`, and it was read (not a kind of
//!   file the scan does not read).
//! - The capabilities, the domains, the commands and the dependencies of the new version are each a subset of the
//!   approved version's.
//! - The scan is complete, nothing is rejected, and no finding above `info` is about something other than a file
//!   unless the approved report had it too.
//!
//! Anything else is not eligible and goes to a person. The function does not know that the approved report was
//! approved: the caller hands it the report of a version a person approved, and nothing else.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::capability::{Added, added};
use crate::finding::{Class, Finding};
use crate::report::{FileClass, FileReport, Report, Verdict};

/// The answer of [`compare`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comparison {
    /// The new version may take the automatic path.
    pub eligible: bool,
    /// Why it may not, one sentence each. Empty when it may.
    pub reasons: Vec<String>,
    /// Files with the same sha256 as in the approved version.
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

/// Sets the report of a new version against the report of the last version a person approved.
#[must_use]
pub fn compare(approved: &Report, new: &Report) -> Comparison {
    let mut out = Comparison::default();
    if approved.files.is_empty() {
        out.reasons.push("the report of the approved version has no record of its files".to_owned());
    }
    if new.files.is_empty() {
        out.reasons.push("the report of the new version has no record of its files".to_owned());
    }
    if !new.complete {
        out.reasons.push("the scan of the new version did not read everything".to_owned());
    }
    if new.verdict == Verdict::Reject {
        out.reasons.push("the new version has a finding that rejects it".to_owned());
    }
    if approved.plugin != new.plugin || new.plugin.is_none() {
        out.reasons.push("the two reports are not about the same plugin".to_owned());
    }
    if approved.profile != new.profile {
        out.reasons.push("the two reports were made with different profiles".to_owned());
    }
    out.added = added(&approved.capabilities, &new.capabilities);
    if !out.added.is_empty() {
        let list: Vec<String> = out.added.iter().map(|item| format!("{} {}", item.group, item.item)).collect();
        out.reasons.push(format!("the new version adds capabilities: {}", list.join(", ")));
    }
    if out.reasons.iter().any(|reason| reason.contains("no record of its files")) {
        // Without the files nothing can be inherited, and nothing is said about them.
        out.eligible = false;
        return out;
    }

    let old_files: BTreeMap<&str, &FileReport> = approved.files.iter().map(|file| (file.path.as_str(), file)).collect();
    let new_paths: BTreeSet<&str> = new.files.iter().map(|file| file.path.as_str()).collect();
    out.removed =
        approved.files.iter().filter(|file| !new_paths.contains(file.path.as_str())).map(|f| f.path.clone()).collect();

    for file in &new.files {
        let own = findings_of(new, file);
        match old_files.get(file.path.as_str()) {
            Some(old) if old.sha256 == file.sha256 => {
                out.inherited.push(file.path.clone());
                // What the person saw of this file is inherited, and nothing else.
                let seen = findings_of(approved, old);
                for finding in own.iter().filter(|finding| finding.class != Class::Info) {
                    if !seen.iter().any(|before| same_finding(before, finding)) {
                        out.reasons.push(format!(
                            "`{}` did not change but has a finding the approved version did not have (`{}`)",
                            file.path, finding.code
                        ));
                    }
                }
            }
            known => {
                if known.is_some() {
                    out.changed.push(file.path.clone());
                } else {
                    out.new_files.push(file.path.clone());
                }
                if file.class == FileClass::Other {
                    out.reasons.push(format!("`{}` is a kind of file the scan does not read", file.path));
                }
                if let Some(finding) = own.iter().find(|finding| finding.class != Class::Info) {
                    out.reasons.push(format!(
                        "`{}` {} and has a finding (`{}`)",
                        file.path,
                        if known.is_some() { "changed" } else { "is new" },
                        finding.code
                    ));
                }
            }
        }
    }

    // Findings that are not about a file of the archive (the layout, the lockfile, the manifest against the code, a
    // capability the baseline lacks): only the ones the approved report had.
    let known_paths: BTreeSet<&str> = new_paths;
    let approved_paths: BTreeSet<&str> = old_files.keys().copied().collect();
    for finding in new.findings.iter().filter(|finding| finding.class != Class::Info) {
        let about_a_file = finding.file.as_deref().is_some_and(|path| known_paths.contains(path));
        if about_a_file {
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
