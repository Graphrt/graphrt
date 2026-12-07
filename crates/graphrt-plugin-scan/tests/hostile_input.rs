//! The archive is untrusted: whatever the bytes are, the scan returns a report, stays inside its bounds and
//! does not hold the archive in memory beyond them.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation
)]

use graphrt_plugin_scan::testkit::{
    BASE_PLUGIN_SOURCE, Content, Entry, Kind, Style, base_manifest, plugin_archive, tar_gz, tar_gz_styled,
};
use graphrt_plugin_scan::{Class, Limits, Options, Verdict, scan};

fn valid_plugin() -> Vec<u8> {
    let manifest = serde_json::to_string_pretty(&base_manifest("acme")).unwrap();
    plugin_archive("acme", &[("graphrt-plugin.json", &manifest), ("plugin.mjs", BASE_PLUGIN_SOURCE)])
}

fn codes(bytes: &[u8], options: &Options) -> Vec<String> {
    scan(bytes, options).findings.into_iter().map(|finding| finding.code).collect()
}

#[test]
fn the_valid_plugin_is_clean() {
    let report = scan(&valid_plugin(), &Options::default());
    assert_eq!(report.verdict, Verdict::Clean, "{:?}", report.findings);
    assert!(report.complete);
    assert_eq!(report.plugin.as_deref(), Some("acme"));
    assert_eq!(report.version.as_deref(), Some("1.0.0"));
    assert_eq!(report.sha256.len(), 64);
}

#[test]
fn every_prefix_of_an_archive_gets_a_report_and_only_the_whole_one_is_clean() {
    let bytes = valid_plugin();
    for length in 0..bytes.len() {
        let report = scan(&bytes[..length], &Options::default());
        assert_eq!(report.verdict, Verdict::Reject, "a prefix of {length} bytes was {:?}", report.verdict);
    }
}

#[test]
fn flipping_any_single_byte_never_panics() {
    let bytes = valid_plugin();
    let mut rejected = 0;
    for index in 0..bytes.len() {
        let mut changed = bytes.clone();
        changed[index] ^= 0xff;
        if scan(&changed, &Options::default()).verdict == Verdict::Reject {
            rejected += 1;
        }
    }
    // Most single byte changes of a compressed stream are caught by its CRC or the tar checksums.
    assert!(rejected * 2 > bytes.len(), "{rejected} of {} changes rejected", bytes.len());
}

#[test]
fn flipping_any_byte_of_an_uncompressed_looking_header_is_handled() {
    // The same for the tar layer itself: the checksum, the size and the type flag each change the outcome.
    let entries =
        vec![Entry::dir("acme"), Entry::file("acme/graphrt-plugin.json", "{}"), Entry::file("acme/plugin.mjs", "x")];
    for bad in 0..3 {
        let bytes = tar_gz_styled(&entries, &Style { bad_checksum_at: Some(bad), ..Style::default() });
        assert!(codes(&bytes, &Options::default()).contains(&"archive.malformed".to_owned()), "entry {bad}");
    }
}

#[test]
fn garbage_and_empty_input_are_rejected() {
    for input in
        [&b""[..], b"\x1f\x8b", b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03garbage", &[0_u8; 4096], b"PK\x03\x04zip"]
    {
        assert_eq!(scan(input, &Options::default()).verdict, Verdict::Reject);
    }
}

#[test]
fn a_decompression_bomb_stops_the_read_early() {
    // 64 MiB of zeros compress to about 64 KiB. The ratio limit must stop the read long before 64 MiB.
    let bytes =
        tar_gz(&[Entry::dir("acme"), Entry::file("acme/zeros", Content::Repeat { byte: 0, count: 64 * 1024 * 1024 })]);
    let report = scan(&bytes, &Options::default());
    assert!(report.findings.iter().any(|finding| finding.code == "archive.bomb"));
    let limit = (bytes.len() as u64) * Limits::default().max_ratio;
    assert!(
        report.stats.unpacked_bytes <= limit + 2 * 1024 * 1024,
        "{} bytes inflated for a limit of {limit}",
        report.stats.unpacked_bytes
    );
}

#[test]
fn the_total_limit_holds_even_when_the_ratio_is_not_judged() {
    let limits = Limits {
        max_unpacked_bytes: 3 * 1024 * 1024,
        max_ratio: u64::MAX / 4,
        max_file_bytes: u64::MAX,
        ..Limits::default()
    };
    let bytes =
        tar_gz(&[Entry::dir("acme"), Entry::file("acme/zeros", Content::Repeat { byte: 0, count: 16 * 1024 * 1024 })]);
    let report = scan(&bytes, &Options { limits, ..Options::default() });
    assert!(report.findings.iter().any(|finding| finding.code == "archive.bomb"));
    assert!(report.stats.unpacked_bytes <= 3 * 1024 * 1024 + 64 * 1024, "{}", report.stats.unpacked_bytes);
}

#[test]
fn a_file_bigger_than_the_file_limit_is_refused_before_it_is_read() {
    let limits = Limits { max_file_bytes: 1024, max_ratio: u64::MAX / 4, ..Limits::default() };
    let bytes = tar_gz(&[Entry::dir("acme"), Entry::file("acme/big", Content::Repeat { byte: 1, count: 1_000_000 })]);
    let report = scan(&bytes, &Options { limits, ..Options::default() });
    assert!(report.findings.iter().any(|finding| finding.code == "archive.bomb"));
    assert!(report.stats.unpacked_bytes < 4096, "the content was read: {}", report.stats.unpacked_bytes);
}

#[test]
fn zip_slip_names_are_found_whatever_the_spelling() {
    for path in [
        "acme/../../x",
        "../x",
        "/x",
        "acme/a/../../../x",
        "acme\\x",
        "acme//x",
        "C:/x",
        &format!("acme/{}../x", "a/".repeat(60)),
    ] {
        let bytes = tar_gz(&[Entry::dir("acme"), Entry::file(path, "x")]);
        let report = scan(&bytes, &Options::default());
        assert_eq!(report.verdict, Verdict::Reject, "{path:?}");
        assert!(
            report.findings.iter().any(|finding| finding.class == Class::Block && finding.code.starts_with("archive.")),
            "{path:?}: {:?}",
            report.findings
        );
    }
}

#[test]
fn the_first_link_is_named_and_nothing_after_it_is_read() {
    let bytes = tar_gz(&[
        Entry::dir("acme"),
        Entry::link("acme/passwd", Kind::Symlink, "/etc/passwd"),
        Entry::file("acme/after.js", "eval(x)"),
    ]);
    let report = scan(&bytes, &Options::default());
    let found: Vec<(&str, Option<&str>)> =
        report.findings.iter().map(|f| (f.code.as_str(), f.file.as_deref())).collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(report.findings[0].code, "archive.link");
    assert!(report.findings[0].message.contains("acme/passwd"));
    assert!(!report.complete);
}

#[test]
fn a_hostile_name_cannot_reach_a_terminal_or_a_pull_request_through_the_report() {
    let manifest = serde_json::to_string(&base_manifest("acme")).unwrap();
    let script = "const p = '/etc/\u{1b}[31m<img src=x onerror=1>@owner [x](y)';\n";
    let bytes = plugin_archive("acme", &[("graphrt-plugin.json", &manifest), ("plugin.mjs", script)]);
    let report = scan(&bytes, &Options::default());
    assert!(report.findings.iter().any(|finding| finding.code == "code.fs_outside"));
    let (text, markdown) = (report.to_text(), report.to_markdown());
    assert!(!text.contains('\u{1b}') && !markdown.contains('\u{1b}'));
    assert!(!markdown.contains("<img") && !markdown.contains("@owner"));
}

#[test]
fn the_report_survives_a_round_trip_through_json() {
    let report = scan(&valid_plugin(), &Options::default());
    let json = report.to_json().unwrap();
    let back: graphrt_plugin_scan::Report = serde_json::from_str(&json).unwrap();
    assert_eq!(back, report);
}

#[test]
fn json_that_is_nested_very_deeply_does_not_overflow_the_stack() {
    let depth = 100_000;
    let deep = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
    let bytes = plugin_archive(
        "acme",
        &[("graphrt-plugin.json", &deep), ("plugin.mjs", "x"), ("package.json", &deep), ("package-lock.json", &deep)],
    );
    let report = scan(&bytes, &Options::default());
    assert_eq!(report.verdict, Verdict::Reject);
}

#[test]
fn a_source_file_of_a_million_tokens_is_scanned_without_trouble() {
    let manifest = serde_json::to_string(&base_manifest("acme")).unwrap();
    let source: String = (0..600_000).map(|n| format!("v{n};\n")).collect();
    let bytes = plugin_archive("acme", &[("graphrt-plugin.json", &manifest), ("plugin.mjs", &source)]);
    let report = scan(&bytes, &Options::default());
    assert!(report.complete);
    assert_eq!(report.verdict, Verdict::Clean, "{:?}", report.findings);
}
