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
fn a_source_file_over_the_limit_is_reported_not_read_and_a_big_legitimate_one_is_read() {
    let manifest = serde_json::to_string(&base_manifest("acme")).unwrap();
    let huge: String = (0..600_000).map(|n| format!("v{n};\n")).collect();
    let bytes = plugin_archive("acme", &[("graphrt-plugin.json", &manifest), ("plugin.mjs", &huge)]);
    let report = scan(&bytes, &Options::default());
    assert!(!report.complete);
    assert_eq!(report.verdict, Verdict::Review);
    assert!(report.findings.iter().any(|finding| finding.code == "code.too_large"));
    // 200 KiB of ordinary statements is within the limit and is read to the end.
    let big: String = (0..8_000).map(|n| format!("export const v{n} = {n};\n")).collect();
    let bytes = plugin_archive("acme", &[("graphrt-plugin.json", &manifest), ("plugin.mjs", &big)]);
    let report = scan(&bytes, &Options::default());
    assert!(report.complete, "{:?}", report.findings);
    assert_eq!(report.verdict, Verdict::Clean, "{:?}", report.findings);
}

#[test]
fn deeply_nested_source_does_not_overflow_the_stack() {
    let manifest = serde_json::to_string(&base_manifest("acme")).unwrap();
    for unit in ["(", "!", "a?b:", "a=>", "a=", "new ", "[", "{a:", "`${", "- ", "await ", "typeof "] {
        let source = unit.repeat(200_000 / unit.len());
        let bytes = plugin_archive("acme", &[("graphrt-plugin.json", &manifest), ("plugin.mjs", &source)]);
        let report = scan(&bytes, &Options::default());
        assert_ne!(report.verdict, Verdict::Clean, "{unit:?}");
    }
}

#[test]
fn random_javascript_fragments_never_crash_the_parser_or_come_out_clean_when_broken() {
    const PIECES: [&str; 40] = [
        "eval(",
        "require(",
        "import(",
        "(0, eval)",
        "globalThis",
        "process.env",
        "new Function(",
        "`${",
        "}`",
        "=>",
        "async ",
        "await ",
        "class A extends ",
        "{",
        "}",
        "(",
        ")",
        "[",
        "]",
        ";",
        ",",
        "?",
        ":",
        "!",
        "...",
        "/",
        "/*",
        "*/",
        "'",
        "\"",
        "<!--",
        "\\u0065",
        "\u{a0}",
        "x",
        "1",
        "typeof ",
        "new ",
        "yield ",
        "=",
        "a.b.c",
    ];
    let manifest = serde_json::to_string(&base_manifest("acme")).unwrap();
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..1500 {
        let length = 1 + usize::try_from(next() % 60).unwrap();
        let source: String =
            (0..length).map(|_| PIECES[usize::try_from(next() % PIECES.len() as u64).unwrap()]).collect();
        let bytes = plugin_archive("acme", &[("graphrt-plugin.json", &manifest), ("plugin.mjs", &source)]);
        let report = scan(&bytes, &Options::default());
        // Whatever it is, it has a report, and a file that does not parse is never clean.
        if report.findings.iter().any(|finding| finding.code == "code.unparsed") {
            assert_ne!(report.verdict, Verdict::Clean, "{source:?}");
            assert!(!report.complete, "{source:?}");
        }
    }
}

#[test]
fn a_lockfile_padded_with_a_big_array_is_read_without_keeping_it() {
    let manifest = serde_json::to_string(&base_manifest("acme")).unwrap();
    let mut state = 12345_u64;
    let numbers: String = (0..2_000_000)
        .map(|_| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            format!("{},", (state >> 33) % 100_000)
        })
        .collect();
    let lock = format!("{{\"lockfileVersion\":3,\"packages\":{{}},\"x\":[{numbers}0]}}");
    assert!(lock.len() < 16 * 1024 * 1024);
    let bytes = plugin_archive(
        "acme",
        &[
            ("graphrt-plugin.json", &manifest),
            ("plugin.mjs", "export const run = () => 1;\n"),
            ("package.json", "{\"name\":\"acme\"}"),
            ("package-lock.json", &lock),
        ],
    );
    // The time of the scan is not compared with a number of seconds, which says how fast and how busy the machine
    // is (9.2 s on an Intel macOS runner with the other tests of this file running beside it, 0.5 s on a laptop).
    // It is compared with one pass of a JSON parser that keeps nothing over the same lockfile, taken right before
    // and right after the scan: on every machine measured the scan costs 4 to 7 such passes.
    let one_pass = || {
        let started = std::time::Instant::now();
        assert!(serde_json::from_slice::<serde::de::IgnoredAny>(lock.as_bytes()).is_ok());
        started.elapsed()
    };
    let before = one_pass();
    let started = std::time::Instant::now();
    let report = scan(&bytes, &Options::default());
    let scanned = started.elapsed();
    let pass = before.max(one_pass());
    assert_eq!(report.verdict, Verdict::Clean, "{:?}", report.findings);
    assert!(scanned < pass * 40, "the scan took {scanned:?}, one pass over the lockfile takes {pass:?}");
}

#[test]
fn a_flood_of_key_ids_is_stopped_by_the_work_budget_and_is_not_clean() {
    let manifest = serde_json::to_string(&base_manifest("acme")).unwrap();
    let mut state = 777_u64;
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    // About 21 MiB of key ids that look like AWS access keys, each with a different tail.
    let flood: String = (0..1_000_000)
        .map(|_| {
            let tail: String = (0..16)
                .map(|_| {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    char::from(alphabet[usize::try_from((state >> 33) % 32).unwrap()])
                })
                .collect();
            format!("AKIA{tail}\n")
        })
        .collect();
    let bytes = plugin_archive(
        "acme",
        &[("graphrt-plugin.json", &manifest), ("plugin.mjs", "export const run = () => 1;\n"), ("keys.txt", &flood)],
    );
    let started = std::time::Instant::now();
    let report = scan(&bytes, &Options::default());
    let elapsed = started.elapsed();
    assert!(report.findings.iter().any(|finding| finding.code == "secret.incomplete"), "{:?}", report.findings);
    assert!(!report.complete);
    assert_eq!(report.verdict, Verdict::Review);
    // Debug build on a slow runner: the budget keeps the scan to seconds even for the biggest file the limits allow.
    assert!(elapsed.as_secs() < 30, "took {elapsed:?}");
}

#[test]
fn nested_calls_in_many_big_files_are_read_in_bounded_time() {
    // `eval(a+eval(b+...` 262 KB deep, twelve files: the rules used to read the arguments of every call again, which
    // took 47 s in a release build. The probe of a call is bounded now and the scan has a work budget.
    let manifest = serde_json::to_string(&base_manifest("acme")).unwrap();
    let mut state = 5_u64;
    let mut files: Vec<(String, String)> = Vec::new();
    for index in 0..12 {
        let mut source = String::from("x=");
        let count = 262_000 / 10;
        for _ in 0..count {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            source.push_str(&format!("eval(q{:02x}+", (state >> 40) & 0xff));
        }
        source.push('1');
        source.push_str(&")".repeat(count));
        files.push((format!("f{index}.mjs"), source));
    }
    let mut entries: Vec<(&str, &str)> =
        vec![("graphrt-plugin.json", &manifest), ("plugin.mjs", "export const run = () => 1;\n")];
    entries.extend(files.iter().map(|(name, text)| (name.as_str(), text.as_str())));
    let bytes = plugin_archive("acme", &entries);
    let started = std::time::Instant::now();
    let report = scan(&bytes, &Options::default());
    let elapsed = started.elapsed();
    assert_ne!(report.verdict, Verdict::Clean);
    // A debug build is several times slower than release, and this was 47 s in release.
    assert!(elapsed.as_secs() < 30, "took {elapsed:?}");
}

#[test]
fn a_scan_that_runs_out_of_work_is_a_review_with_incomplete_not_clean_and_not_a_failure() {
    let manifest = serde_json::to_string(&base_manifest("acme")).unwrap();
    let statements: String = (0..8_000).map(|n| format!("const v{n} = f{n}({n});\n")).collect();
    let bytes = plugin_archive("acme", &[("graphrt-plugin.json", &manifest), ("plugin.mjs", &statements)]);
    let limits = graphrt_plugin_scan::Limits { max_ast_nodes: 4_000, ..graphrt_plugin_scan::Limits::default() };
    let report = scan(&bytes, &Options { limits, ..Options::default() });
    assert_eq!(report.verdict, Verdict::Review);
    assert!(!report.complete);
    assert!(report.findings.iter().any(|finding| finding.code == "scan.budget"), "{:?}", report.findings);
    // The time limit is the same: a deadline in the past stops the scan at its first file.
    let limits = graphrt_plugin_scan::Limits { max_scan_millis: 0, ..graphrt_plugin_scan::Limits::default() };
    let report = scan(&bytes, &Options { limits, ..Options::default() });
    assert!(!report.complete);
    assert_ne!(report.verdict, Verdict::Clean);
}

/// Many files, each with a different set of names: the sets the report keeps are bounded for the whole scan.
fn flood_archive(kind: &str, files: usize, names_per_file: usize) -> Vec<u8> {
    let manifest = serde_json::to_string(&base_manifest("acme")).unwrap();
    let mut sources: Vec<(String, String)> = Vec::new();
    for file in 0..files {
        let mut text = String::from("import { spawn } from 'node:child_process';\n");
        for name in 0..names_per_file {
            let n = file * names_per_file + name;
            match kind {
                "domains" => text.push_str(&format!("f('https://h{n}.host{file}-flood.io/');\n")),
                "env" => text.push_str(&format!("f(process.env.VAR_{n});\n")),
                "commands" => text.push_str(&format!("spawn('prog{n}', ['-v']);\n")),
                _ => text.push_str(&format!("f('src/dir{n}/file{n}.mjs');\n")),
            }
        }
        sources.push((format!("flood{file}.mjs"), text));
    }
    let mut files: Vec<(&str, &str)> =
        vec![("graphrt-plugin.json", &manifest), ("plugin.mjs", "export const run = () => 1;\n")];
    files.extend(sources.iter().map(|(path, text)| (path.as_str(), text.as_str())));
    plugin_archive("acme", &files)
}

#[test]
fn a_flood_of_distinct_names_is_stopped_by_the_set_bounds_and_the_report_stays_small() {
    let limits =
        Limits { max_domains: 500, max_env_names: 200, max_commands: 50, max_mentions: 3_000, ..Limits::default() };
    for kind in ["domains", "env", "commands", "mentions"] {
        let bytes = flood_archive(kind, 20, 1_000);
        let started = std::time::Instant::now();
        let report = scan(&bytes, &Options { limits: limits.clone(), ..Options::default() });
        assert!(report.findings.iter().any(|finding| finding.code == "scan.budget"), "{kind}: {:?}", report.findings);
        assert!(!report.complete, "{kind}");
        assert_eq!(report.verdict, Verdict::Review, "{kind}");
        assert!(report.capabilities.domains.len() <= 500, "{kind}: {}", report.capabilities.domains.len());
        assert!(report.capabilities.commands.len() <= 50, "{kind}: {}", report.capabilities.commands.len());
        assert!(report.to_json().unwrap().len() < 256 * 1024, "{kind}: the report is too large");
        assert!(started.elapsed().as_secs() < 20, "{kind}: {:?}", started.elapsed());
    }
}

#[test]
fn the_default_set_bounds_keep_a_million_host_names_out_of_the_report() {
    // 200 files of 5 000 hosts each, a million different names (the review found 3.95 million: 18 s, 1.5 GB).
    let bytes = flood_archive("domains", 200, 5_000);
    let started = std::time::Instant::now();
    let report = scan(&bytes, &Options::default());
    assert!(report.findings.iter().any(|finding| finding.code == "scan.budget"), "{:?}", report.findings);
    assert!(!report.complete);
    assert_eq!(report.verdict, Verdict::Review);
    assert!(report.capabilities.domains.len() <= Limits::default().max_domains as usize);
    assert!(report.to_json().unwrap().len() < 1024 * 1024);
    // A bound on the clock of the machine: generous enough for the slowest CI runner (an Intel
    // macOS runner took 65 s in a debug build, a laptop takes about 16 s), and still far below what
    // a scan that keeps every name would take.
    assert!(started.elapsed().as_secs() < 240, "{:?}", started.elapsed());
}
