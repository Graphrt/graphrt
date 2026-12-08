//! What `graphrt plugin publish` says about the scan of the plugin marketplace: the preflight before an upload, and the
//! scan record in `--status`.
//!
//! The preflight runs the offline rules of `graphrt plugin check` on the archive that would be uploaded, byte for byte.
//! A `block` finding stops the publish before the sign in and the upload, with the findings. A `review` finding only says
//! that a person will read the submission, and why. The preflight is a convenience for the publisher and not a defence:
//! the marketplace scans every upload again, with the feeds this check does not have (ClamAV, OSV), and decides.
//!
//! `--status` shows the `scan` of a submission as the marketplace API (0.5.0, `docs/api.md`) gives it: `scan.verdict`,
//! `scan.complete`, `scan.findings[]` (`code`, `class`, `file`, `line`, `message`), `scan.permissions.added[]` (`group`,
//! `item`) and `scan.decision.reasons[]` (`rule`, `code`, `detail`), and `note` of a rejected submission. A field that is
//! not there is left out, and a status this client does not know is shown as it is.

use std::fmt::Write as _;
use std::io::Write;

use graphrt_plugin_scan::{Class, Finding, Options, Profile, Report, Verdict, scan};
use serde_json::Value;

use crate::error::CliError;
use crate::terminal_text::{MAX_TOTAL, clean, code, known, total};

/// How many findings are listed before "and N more".
const LISTED: usize = 20;

/// Runs the rules on the archive that would be uploaded.
///
/// # Errors
/// A failure (exit 1) when the check finds something that the marketplace rejects, after printing the findings. Nothing is
/// sent anywhere.
pub fn preflight(archive: &[u8], out: &mut impl Write) -> Result<(), CliError> {
    let report = scan(archive, &Options { profile: Profile::Publish, ..Options::default() });
    let text = total(render_preflight(&report), MAX_TOTAL);
    write!(out, "{text}").map_err(|error| CliError::failed(error.to_string()))?;
    if report.verdict == Verdict::Reject {
        return Err(CliError::failed(
            "not submitted: the check found what the marketplace rejects (above). Fix it and publish again; `graphrt plugin check <folder>` runs the same rules.",
        ));
    }
    Ok(())
}

/// What the preflight prints for a report.
fn render_preflight(report: &Report) -> String {
    let mut text = String::new();
    match report.verdict {
        Verdict::Reject => {
            let _ = writeln!(text, "preflight: the marketplace would reject this version. It was not submitted.");
            list(&mut text, &findings_of(report, &[Class::Block]));
        }
        Verdict::Review => {
            let _ = writeln!(text, "preflight: a person will review this version before it is published, because of:");
            list(&mut text, &findings_of(report, &[Class::Review]));
            if !report.complete {
                let _ =
                    writeln!(text, "  the check could not read everything, and a check that could not is never clean");
            }
            let _ = writeln!(text, "it is submitted all the same, the marketplace scans it again.");
        }
        Verdict::Clean => {
            let _ = writeln!(
                text,
                "preflight: no finding. The marketplace scans the upload again and a person still reviews it."
            );
        }
    }
    text
}

fn findings_of<'a>(report: &'a Report, classes: &[Class]) -> Vec<&'a Finding> {
    report.findings.iter().filter(|finding| classes.contains(&finding.class)).collect()
}

fn list(text: &mut String, findings: &[&Finding]) {
    for finding in findings.iter().take(LISTED) {
        let place = match (&finding.file, finding.line) {
            (Some(file), Some(line)) => format!("{}:{line} ", clean(file)),
            (Some(file), None) => format!("{} ", clean(file)),
            _ => String::new(),
        };
        let _ = writeln!(
            text,
            "  {:<6} {:<26} {place}{}",
            finding.class.as_str(),
            code(&finding.code),
            clean(&finding.message)
        );
    }
    if findings.len() > LISTED {
        let _ = writeln!(text, "  and {} more (`graphrt plugin check` lists them all)", findings.len() - LISTED);
    }
}

/// The classes, verdicts, outcomes and groups of the marketplace API (`docs/api.md`); another value is shown as `unknown`.
const CLASSES: [&str; 3] = ["block", "review", "info"];
const VERDICTS: [&str; 3] = ["reject", "review", "clean"];
const OUTCOMES: [&str; 2] = ["rejected", "review"];
const GROUPS: [&str; 6] = ["manifest", "exec", "observed", "domain", "command", "dependency"];

/// The text of the submission `--status` prints below its row: what the scan found and why it waits, from the record
/// the marketplace keeps. Every value in it is the marketplace's (and some are the archive's), so every value is cleaned,
/// a value that should be one of a list is checked against it, and the lists are cut. Empty for a submission that has
/// nothing to add.
#[must_use]
pub fn render_submission(submission: &Value) -> String {
    let str_of = |value: &Value, field: &str| value.get(field).and_then(Value::as_str).unwrap_or_default().to_owned();
    let text = |value: &Value, field: &str| clean(&str_of(value, field));
    let list_of = |value: Option<&Value>| -> Vec<Value> {
        value.and_then(Value::as_array).map(|list| list.iter().take(LISTED + 1).cloned().collect()).unwrap_or_default()
    };
    let status = str_of(submission, "status");
    let mut out = String::new();
    let note = text(submission, "note");
    match status.as_str() {
        "scanning" => {
            let _ = writeln!(out, "  scanning: the marketplace is reading the archive, ask again in a minute");
        }
        "rejected" => {
            let _ = writeln!(out, "  rejected{}", if note.is_empty() { String::new() } else { format!(": {note}") });
        }
        "pending" => {
            let _ = writeln!(out, "  pending: scanned, waiting for a person to review it");
        }
        _ => {}
    }
    let Some(scan) = submission.get("scan").filter(|scan| scan.is_object()) else {
        return out;
    };
    let verdict = known(&str_of(scan, "verdict"), &VERDICTS);
    let complete = scan.get("complete").and_then(Value::as_bool).unwrap_or(false);
    let _ = writeln!(
        out,
        "  scan: {verdict}{}",
        if complete { "" } else { " (the scan did not read everything, so it is never clean)" }
    );
    // Block first, then review, then info.
    let order = |class: &str| CLASSES.iter().position(|known| *known == class).unwrap_or(CLASSES.len());
    let mut findings = list_of(scan.get("findings"));
    findings.sort_by_key(|finding| order(&str_of(finding, "class")));
    for finding in findings.iter().take(LISTED) {
        let file = text(finding, "file");
        let place = match (file.is_empty(), finding.get("line").and_then(Value::as_u64)) {
            (false, Some(line)) => format!("{file}:{line} "),
            (false, None) => format!("{file} "),
            _ => String::new(),
        };
        let _ = writeln!(
            out,
            "    {:<7} {:<26} {place}{}",
            known(&str_of(finding, "class"), &CLASSES),
            code(&str_of(finding, "code")),
            text(finding, "message")
        );
    }
    if findings.len() > LISTED {
        let _ = writeln!(out, "    and more");
    }
    let reasons = list_of(scan.pointer("/decision/reasons"));
    if !reasons.is_empty() {
        let outcome = known(&str_of(scan.get("decision").unwrap_or(&Value::Null), "outcome"), &OUTCOMES);
        let _ = writeln!(
            out,
            "  {}:",
            if outcome == "rejected" { "rejected because" } else { "waits for a person because" }
        );
        for reason in reasons.iter().take(LISTED) {
            let _ = writeln!(out, "    {}: {}", code(&str_of(reason, "code")), text(reason, "detail"));
        }
    }
    let added = list_of(scan.pointer("/permissions/added"));
    if !added.is_empty() {
        let _ = writeln!(out, "  adds to the last published version:");
        for item in added.iter().take(LISTED) {
            let _ = writeln!(out, "    {} {}", known(&str_of(item, "group"), &GROUPS), text(item, "item"));
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use serde_json::json;

    const MANIFEST: &str = r#"{"name": "acme-crm", "version": "1.2.0", "description": "Acme", "runtime": "process", "command": "node", "args": ["plugin.mjs"], "permissions": {"network": false, "secrets": false, "env": []}, "nodes": [{"kind": "acme-crm.ping", "title": "Ping"}]}"#;

    /// The plugin folder packed the way `graphrt plugin publish` packs it.
    fn archive(files: &[(&str, &str)]) -> Vec<u8> {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("graphrt-preflight-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("graphrt-plugin.json"), MANIFEST).unwrap();
        for (path, text) in files {
            std::fs::write(dir.join(path), text).unwrap();
        }
        let bytes = crate::plugin_pack::pack_dir(&dir, "acme-crm").unwrap().bytes;
        std::fs::remove_dir_all(&dir).unwrap();
        bytes
    }

    #[test]
    fn a_blocking_finding_stops_the_publish_and_names_the_finding() {
        let token = ["ghp", "_aB3dE6gH9jK2mN5pQ8sT1vW4yZ7bC0eF3hJ6"].concat();
        let bytes = archive(&[("plugin.mjs", &format!("export const t = '{token}';\n"))]);
        let mut out = Vec::new();
        let error = preflight(&bytes, &mut out).unwrap_err();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("would reject"), "{text}");
        assert!(text.contains("block") && text.contains("secret.github") && text.contains("plugin.mjs"), "{text}");
        assert!(!text.contains(&token), "the finding must not print the secret: {text}");
        assert!(error.to_string().contains("not submitted"), "{error}");
    }

    #[test]
    fn a_review_finding_only_says_a_person_will_read_it_and_why() {
        let bytes = archive(&[("plugin.mjs", "export const run = (x) => eval(x);\n")]);
        let mut out = Vec::new();
        preflight(&bytes, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("a person will review"), "{text}");
        assert!(text.contains("code.eval") && text.contains("plugin.mjs"), "{text}");
        assert!(text.contains("scans it again"), "{text}");
        assert!(!text.contains("would reject"), "{text}");
    }

    #[test]
    fn a_clean_plugin_says_so_and_that_the_marketplace_still_decides() {
        let mut out = Vec::new();
        preflight(&archive(&[("plugin.mjs", "export const run = () => 1;\n")]), &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("no finding") && text.contains("scans the upload again"), "{text}");
    }

    #[test]
    fn what_the_archive_says_is_cleaned_before_the_preflight_prints_it() {
        // A path in a string of the code, with bidi, a line separator, an escape and zero width characters.
        let source = "import fs from 'node:fs';\nfs.readFileSync('/etc/\u{202e}\u{2028}\u{200b}\\u001b[2Jpasswd');\nexport const run = () => 1;\n";
        let mut out = Vec::new();
        preflight(&archive(&[("plugin.mjs", source)]), &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        for ch in text.chars() {
            assert!(ch == '\n' || !crate::terminal_text::unsafe_char(ch), "U+{:04X} in {text}", u32::from(ch));
        }
        assert!(text.contains("/etc/"), "{text}");
        // And the whole is cut.
        let many: String = (0..5000).map(|n| format!("eval(x{n});\n")).collect();
        let mut out = Vec::new();
        let _ = preflight(&archive(&[("plugin.mjs", &many)]), &mut out);
        assert!(out.len() < 40_000, "{}", out.len());
    }

    #[test]
    fn a_long_list_is_cut_and_the_text_of_an_archive_has_no_control_characters() {
        let many: String = (0..40).map(|n| format!("eval(x{n});\n")).collect();
        let bytes = archive(&[("plugin.mjs", &many)]);
        let mut out = Vec::new();
        let _ = preflight(&bytes, &mut out);
        let text = String::from_utf8(out).unwrap();
        assert!(text.lines().count() < 40, "{text}");
        assert_eq!(clean("a\u{1b}[31mb\nc"), "a?[31mb c");
    }

    #[test]
    fn the_status_of_a_rejected_submission_shows_the_note_the_findings_and_the_reasons() {
        let submission = json!({
            "id": "sub_1", "name": "acme", "version": "1.0.0", "status": "rejected",
            "note": "block findings: secret.github (plugin.mjs)",
            "scan": {
                "verdict": "reject", "complete": true, "shadow": true,
                "findings": [
                    {"code": "code.eval", "class": "review", "file": "lib/x.mjs", "line": 3, "message": "eval of a value"},
                    {"code": "secret.github", "class": "block", "file": "plugin.mjs", "line": 1, "message": "a GitHub token"}
                ],
                "permissions": {"declared": {}, "observed": ["net.http"], "domains": ["example.com"], "added": []},
                "decision": {"outcome": "rejected", "auto_eligible": false, "reasons": [{"rule": 1, "code": "block_finding", "detail": "secret.github in plugin.mjs"}]}
            }
        });
        let text = render_submission(&submission);
        assert!(text.contains("rejected: block findings: secret.github (plugin.mjs)"), "{text}");
        let block = text.find("secret.github").unwrap();
        let review = text.find("code.eval").unwrap();
        assert!(block < review, "block findings come first: {text}");
        assert!(
            text.contains("plugin.mjs:1") && text.contains("rejected because:") && text.contains("block_finding"),
            "{text}"
        );
    }

    #[test]
    fn the_status_of_a_pending_submission_says_why_a_person_reads_it() {
        let submission = json!({
            "status": "pending",
            "scan": {
                "verdict": "review", "complete": false,
                "findings": [{"code": "net.dynamic", "class": "review", "file": null, "line": null, "message": "a host from a variable"}],
                "permissions": {"added": [{"group": "domain", "item": "api.example.com"}]},
                "decision": {"outcome": "review", "reasons": [{"rule": 4, "code": "capability_added", "detail": "domain api.example.com"}]}
            }
        });
        let text = render_submission(&submission);
        assert!(text.contains("pending: scanned, waiting for a person"), "{text}");
        assert!(text.contains("did not read everything"), "{text}");
        assert!(text.contains("waits for a person because:") && text.contains("capability_added"), "{text}");
        assert!(
            text.contains("adds to the last published version") && text.contains("domain api.example.com"),
            "{text}"
        );
    }

    #[test]
    fn scanning_older_records_and_unknown_shapes_are_shown_as_they_are() {
        assert!(render_submission(&json!({"status": "scanning"})).contains("scanning"));
        // A submission made before the scan existed has no `scan`.
        assert_eq!(render_submission(&json!({"status": "approved", "note": "ok"})), "");
        assert_eq!(render_submission(&json!({"status": "in_review", "review_url": "https://github.com/x/pull/1"})), "");
        // Fields of another type or of a later version do not break it.
        let odd = json!({"status": "pending", "scan": {"verdict": 3, "complete": "yes", "findings": "none", "decision": [], "new_field": {"a": 1}}});
        let text = render_submission(&odd);
        assert!(text.contains("scan: unknown"), "{text}");
        assert_eq!(render_submission(&json!(null)), "");
    }
}
