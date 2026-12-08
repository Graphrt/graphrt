//! The per file record of a report and the automatic path (`compare`): a file that did not change inherits the
//! approval, a file that changed or is new has to read clean, and nothing may be added to what the plugin can do.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use graphrt_plugin_scan::testkit::{base_manifest, plugin_archive};
use graphrt_plugin_scan::{Class, Comparison, FileClass, Options, Report, Verdict, compare, scan};
use sha2::{Digest, Sha256};

const ENTRY: &str = "export const run = () => 1;\n";

fn manifest() -> String {
    let mut manifest = base_manifest("acme");
    manifest["permissions"]["network"] = serde_json::json!(true);
    serde_json::to_string(&manifest).unwrap()
}

fn report(files: &[(&str, &str)]) -> Report {
    let manifest = manifest();
    let mut all: Vec<(&str, &str)> = vec![("graphrt-plugin.json", &manifest)];
    all.extend_from_slice(files);
    scan(&plugin_archive("acme", &all), &Options::default())
}

/// `compare` with the sha256 of the approved archive the way a registry holds it.
fn cmp(approved: &Report, new: &Report) -> Comparison {
    compare(approved, &approved.sha256, new)
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn every_file_has_a_record_with_its_hash_size_class_and_findings() {
    let dynamic = "import https from 'node:https';\nhttps.get(process.argv[2]);\n";
    let report = report(&[
        ("plugin.mjs", ENTRY),
        ("lib/net.mjs", dynamic),
        ("data.json", "{\"a\":1}"),
        ("notes.md", "hello\n"),
        ("tool.bin", "\u{7f}ELF\u{1}"),
        ("run.sh", "#!/bin/sh\n"),
    ]);
    let by_path = |path: &str| report.files.iter().find(|file| file.path == path).unwrap_or_else(|| panic!("{path}"));
    assert_eq!(by_path("plugin.mjs").sha256, hex(ENTRY.as_bytes()));
    assert_eq!(by_path("plugin.mjs").bytes, ENTRY.len() as u64);
    assert_eq!(by_path("plugin.mjs").class, FileClass::Source);
    assert_eq!(by_path("data.json").class, FileClass::Json);
    assert_eq!(by_path("notes.md").class, FileClass::Data);
    assert_eq!(by_path("tool.bin").class, FileClass::Binary);
    assert_eq!(by_path("run.sh").class, FileClass::Other);
    // The findings of a file are the ones whose `file` is the path.
    let net = by_path("lib/net.mjs");
    assert!(!net.findings.is_empty(), "{:?}", report.findings);
    for index in &net.findings {
        assert_eq!(report.findings[*index].file.as_deref(), Some("lib/net.mjs"));
    }
    assert!(by_path("plugin.mjs").findings.is_empty());
    // The records are sorted by path, once each.
    let paths: Vec<&str> = report.files.iter().map(|file| file.path.as_str()).collect();
    let mut sorted = paths.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(paths, sorted);
}

#[test]
fn an_older_report_without_files_still_reads_and_is_never_eligible() {
    let current = report(&[("plugin.mjs", ENTRY)]);
    let mut value = serde_json::to_value(&current).unwrap();
    value.as_object_mut().unwrap().remove("files");
    value.as_object_mut().unwrap().insert("a_field_of_the_future".to_owned(), serde_json::json!(1));
    let old: Report = serde_json::from_value(value).unwrap();
    assert!(old.files.is_empty());
    assert_eq!(old.sha256, current.sha256);
    let answer = cmp(&old, &current);
    assert!(!answer.eligible);
    assert!(answer.reasons.iter().any(|reason| reason.contains("no record of its files")), "{:?}", answer.reasons);
    let answer = cmp(&current, &old);
    assert!(!answer.eligible);
    // A report that has files survives a round trip.
    let again: Report = serde_json::from_str(&current.to_json().unwrap()).unwrap();
    assert_eq!(again, current);
}

#[test]
fn the_same_archive_is_eligible_and_inherits_every_file() {
    let approved = report(&[("plugin.mjs", ENTRY), ("lib/a.mjs", "export const a = 1;\n")]);
    assert_eq!(approved.verdict, Verdict::Clean, "{:?}", approved.findings);
    let answer = cmp(&approved, &approved);
    assert!(answer.eligible, "{:?}", answer.reasons);
    assert!(answer.changed.is_empty() && answer.new_files.is_empty() && answer.removed.is_empty());
    assert_eq!(answer.inherited.len(), approved.files.len());
}

#[test]
fn a_changed_or_new_file_that_reads_clean_is_eligible_and_a_removed_one_is_not() {
    let approved = report(&[
        ("plugin.mjs", ENTRY),
        ("lib/a.mjs", "export const a = 1;\n"),
        ("lib/gone.mjs", "export const g = 1;\n"),
    ]);
    let new = report(&[
        ("plugin.mjs", "export const run = () => 2;\n"),
        ("lib/a.mjs", "export const a = 1;\n"),
        ("lib/b.mjs", "export const b = 2;\n"),
    ]);
    let answer = cmp(&approved, &new);
    assert_eq!(answer.changed, vec!["plugin.mjs".to_owned()]);
    assert_eq!(answer.new_files, vec!["lib/b.mjs".to_owned()]);
    assert_eq!(answer.removed, vec!["lib/gone.mjs".to_owned()]);
    assert!(answer.inherited.contains(&"lib/a.mjs".to_owned()));
    // The removal is the only reason.
    assert!(!answer.eligible);
    assert_eq!(answer.reasons.len(), 1, "{:?}", answer.reasons);
    assert!(answer.reasons[0].contains("lib/gone.mjs"), "{:?}", answer.reasons);
    let kept = report(&[
        ("plugin.mjs", "export const run = () => 2;\n"),
        ("lib/a.mjs", "export const a = 1;\n"),
        ("lib/gone.mjs", "export const g = 1;\n"),
        ("lib/b.mjs", "export const b = 2;\n"),
    ]);
    let answer = cmp(&approved, &kept);
    assert!(answer.eligible, "{:?}", answer.reasons);
}

#[test]
fn a_changed_or_new_file_with_a_finding_is_not_eligible() {
    let approved = report(&[("plugin.mjs", ENTRY)]);
    for (label, files) in [
        ("changed", vec![("plugin.mjs", "export const run = (x) => eval(x);\n")]),
        ("new", vec![("plugin.mjs", ENTRY), ("lib/x.mjs", "export const f = (x) => new Function(x);\n")]),
        ("not read", vec![("plugin.mjs", ENTRY), ("run.sh", "#!/bin/sh\nid\n")]),
    ] {
        let new = report(&files);
        let answer = cmp(&approved, &new);
        assert!(!answer.eligible, "{label}");
        assert!(!answer.reasons.is_empty(), "{label}");
    }
}

#[test]
fn nothing_may_be_added_to_what_the_plugin_can_do() {
    let approved = report(&[("plugin.mjs", "await fetch('https://api.example-host.io/v1');\n")]);
    for (label, source) in [
        (
            "a domain",
            "await fetch('https://api.example-host.io/v1');\nawait fetch('https://other.example-two.io/v1');\n",
        ),
        (
            "a command",
            "import { spawn } from 'node:child_process';\nawait fetch('https://api.example-host.io/v1');\nspawn('ffmpeg', ['-version']);\n",
        ),
        (
            "an observed kind",
            "import fs from 'node:fs';\nawait fetch('https://api.example-host.io/v1');\nfs.writeFileSync('out.txt', 'x');\n",
        ),
    ] {
        let new = report(&[("plugin.mjs", source)]);
        let answer = cmp(&approved, &new);
        assert!(!answer.eligible, "{label}: {:?}", answer.reasons);
        assert!(!answer.added.is_empty(), "{label}");
    }
    // The same plugin with the same capabilities and a changed clean file is eligible.
    let new = report(&[("plugin.mjs", "await fetch('https://api.example-host.io/v1');\nexport const n = 2;\n")]);
    let answer = cmp(&approved, &new);
    assert!(answer.eligible, "{:?}", answer.reasons);
}

#[test]
fn an_unchanged_file_inherits_only_the_findings_the_person_saw() {
    // The approved version has a file with a review finding that a person accepted.
    let risky = "export const all = { ...process.env };\n";
    let approved = report(&[("plugin.mjs", ENTRY), ("lib/risky.mjs", risky)]);
    assert_eq!(approved.verdict, Verdict::Review, "{:?}", approved.findings);
    // The same file, a clean file changed beside it: eligible, the finding is inherited.
    let new = report(&[("plugin.mjs", "export const run = () => 3;\n"), ("lib/risky.mjs", risky)]);
    let answer = cmp(&approved, &new);
    assert!(answer.eligible, "{:?}", answer.reasons);
    // The rules grew a finding for that file that the approved report did not have: not inherited.
    let mut stricter = approved.clone();
    let record = stricter.files.iter().find(|file| file.path == "lib/risky.mjs").unwrap().findings.clone();
    stricter.findings.retain(|finding| finding.file.as_deref() != Some("lib/risky.mjs"));
    for file in &mut stricter.files {
        file.findings.clear();
    }
    assert!(!record.is_empty());
    let answer = cmp(&stricter, &new);
    assert!(!answer.eligible);
    assert!(
        answer.reasons.iter().any(|reason| reason.contains("did not change but has a finding")),
        "{:?}",
        answer.reasons
    );
}

#[test]
fn a_finding_that_is_about_no_file_must_be_in_the_approved_report() {
    let approved = report(&[("plugin.mjs", ENTRY)]);
    let mut new = approved.clone();
    new.findings.push(graphrt_plugin_scan::Finding::new(
        "perm.undeclared_network",
        Class::Review,
        "talks to the network and the manifest does not say so",
    ));
    let answer = cmp(&approved, &new);
    assert!(!answer.eligible);
    // The approved report had it too: a person saw it.
    let mut both = approved.clone();
    both.findings.push(graphrt_plugin_scan::Finding::new(
        "perm.undeclared_network",
        Class::Review,
        "talks to the network and the manifest does not say so",
    ));
    assert!(cmp(&both, &new).eligible, "{:?}", cmp(&both, &new).reasons);
}

#[test]
fn another_plugin_an_incomplete_scan_and_a_rejected_one_are_not_eligible() {
    let approved = report(&[("plugin.mjs", ENTRY)]);
    let mut other = approved.clone();
    other.plugin = Some("other".to_owned());
    assert!(!cmp(&approved, &other).eligible);
    let mut incomplete = approved.clone();
    incomplete.complete = false;
    assert!(!cmp(&approved, &incomplete).eligible);
    let mut rejected = approved.clone();
    rejected.verdict = Verdict::Reject;
    assert!(!cmp(&approved, &rejected).eligible);
}
