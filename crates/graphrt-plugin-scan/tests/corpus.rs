//! The synthetic corpus of the design (section 12): every case in `fixtures/corpus` is built in memory, scanned
//! and compared with what it must produce. Nothing dangerous is stored in the repository: archives are made
//! while the test runs, and credential-shaped values are written in pieces in the fixtures.
//!
//! A case file holds `name`, how to build the archive and `expect`. See `fixtures/generate_corpus.py`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation
)]

use std::path::{Path, PathBuf};

use graphrt_plugin_scan::testkit::{BASE_PLUGIN_SOURCE, Content, Entry, Kind, Style, base_manifest, tar_gz_styled};
use graphrt_plugin_scan::{Class, Limits, Options, Profile, Report, Verdict, scan};
use serde_json::Value;

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/corpus")
}

/// RFC 7386 merge patch: `null` removes a key.
fn merge(target: &mut Value, patch: &Value) {
    match patch {
        Value::Object(patch) => {
            if !target.is_object() {
                *target = Value::Object(serde_json::Map::new());
            }
            let Some(map) = target.as_object_mut() else { return };
            for (key, value) in patch {
                if value.is_null() {
                    map.remove(key);
                } else {
                    merge(map.entry(key.clone()).or_insert(Value::Null), value);
                }
            }
        }
        other => *target = other.clone(),
    }
}

fn content(value: &Value) -> Content {
    match value {
        Value::String(text) => Content::Bytes(text.as_bytes().to_vec()),
        Value::Array(pieces) => {
            let mut bytes = Vec::new();
            for piece in pieces {
                if let Content::Bytes(more) = content(piece) {
                    bytes.extend(more);
                }
            }
            Content::Bytes(bytes)
        }
        Value::Object(map) if map.contains_key("repeat") => {
            let repeat = &map["repeat"];
            Content::Repeat {
                byte: repeat["byte"].as_u64().unwrap_or(0) as u8,
                count: repeat["count"].as_u64().unwrap_or(0),
            }
        }
        Value::Object(map) if map.contains_key("gen") => {
            // Large inputs that would be too big to keep in the repository.
            let count = map["count"].as_u64().unwrap();
            let mut state = 99_u64;
            let mut text = String::new();
            for n in 0..count {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let tail: String = (0..16)
                    .map(|k| {
                        char::from(
                            b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"[usize::try_from((state >> (k + 20)) % 32).unwrap()],
                        )
                    })
                    .collect();
                match map["gen"].as_str().unwrap() {
                    "aws_key_ids" => text.push_str(&format!("AKIA{tail} x\n")),
                    "statements" => text.push_str(&format!("const v{n} = f{n}({n}, 'x{tail}');\n")),
                    other => panic!("unknown generator {other}"),
                }
            }
            Content::Bytes(text.into_bytes())
        }
        Value::Object(map) if map.contains_key("gzip") => {
            let Content::Bytes(inner) = content(&map["gzip"]) else { panic!("gzip of a repeat") };
            let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            std::io::Write::write_all(&mut encoder, &inner).unwrap();
            Content::Bytes(encoder.finish().unwrap())
        }
        Value::Object(map) if map.contains_key("hex") => Content::Bytes(unhex(map["hex"].as_str().unwrap_or(""))),
        other => panic!("cannot build content from {other}"),
    }
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len() / 2).map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).unwrap()).collect()
}

fn kind(entry: &Value) -> Kind {
    match entry["kind"].as_str().unwrap_or("file") {
        "file" => Kind::File,
        "dir" => Kind::Directory,
        "symlink" => Kind::Symlink,
        "hardlink" => Kind::Hardlink,
        "fifo" => Kind::Fifo,
        "other" => Kind::Other(entry["flag"].as_u64().unwrap_or(0) as u8),
        other => panic!("unknown kind {other}"),
    }
}

fn limits(spec: &Value) -> Limits {
    let mut limits = Limits::default();
    let Some(map) = spec["limits"].as_object() else { return limits };
    for (key, value) in map {
        let number = value.as_u64().unwrap();
        match key.as_str() {
            "max_archive_bytes" => limits.max_archive_bytes = number,
            "max_unpacked_bytes" => limits.max_unpacked_bytes = number,
            "max_ratio" => limits.max_ratio = number,
            "max_entries" => limits.max_entries = number as usize,
            "max_depth" => limits.max_depth = number as usize,
            "max_file_bytes" => limits.max_file_bytes = number,
            "max_path_bytes" => limits.max_path_bytes = number as usize,
            "max_source_bytes" => limits.max_source_bytes = number,
            "max_manifest_bytes" => limits.max_manifest_bytes = number,
            "max_ast_nodes" => limits.max_ast_nodes = number,
            "max_scan_millis" => limits.max_scan_millis = number,
            "max_domains" => limits.max_domains = number,
            "max_env_names" => limits.max_env_names = number,
            "max_commands" => limits.max_commands = number,
            "max_mentions" => limits.max_mentions = number,
            "max_package_json_bytes" => limits.max_package_json_bytes = number,
            "max_lockfile_bytes" => limits.max_lockfile_bytes = number,
            other => panic!("unknown limit {other}"),
        }
    }
    limits
}

fn style(spec: &Value) -> Style {
    let map = &spec["style"];
    Style {
        bad_checksum_at: map["bad_checksum_at"].as_u64().map(|at| at as usize),
        trailing_bytes: map["trailing_bytes_hex"].as_str().map(unhex).unwrap_or_default(),
        second_member: map["second_member"].as_bool().unwrap_or(false),
        garbage_after: map["garbage_after_hex"].as_str().map(unhex).unwrap_or_default(),
        no_end_marker: map["no_end_marker"].as_bool().unwrap_or(false),
    }
}

/// The archive a spec describes.
fn build(spec: &Value) -> Vec<u8> {
    if let Some(hex) = spec["raw_hex"].as_str() {
        return unhex(hex);
    }
    let style = style(spec);
    let mut bytes = if let Some(entries) = spec["entries"].as_array() {
        let entries: Vec<Entry> = entries
            .iter()
            .map(|entry| Entry {
                path: entry["path"].as_str().unwrap().to_owned(),
                kind: kind(entry),
                content: content(&entry["content"]),
                link: entry["link"].as_str().unwrap_or("").to_owned(),
            })
            .collect();
        tar_gz_styled(&entries, &style)
    } else {
        let name = spec["plugin"].as_str().unwrap_or("acme");
        let mut manifest = base_manifest(name);
        if let Some(patch) = spec.get("manifest_patch") {
            merge(&mut manifest, patch);
        }
        let mut files: std::collections::BTreeMap<String, Option<Content>> = std::collections::BTreeMap::new();
        files.insert("graphrt-plugin.json".into(), Some(Content::Bytes(serde_json::to_vec_pretty(&manifest).unwrap())));
        files.insert("plugin.mjs".into(), Some(Content::Bytes(BASE_PLUGIN_SOURCE.as_bytes().to_vec())));
        if let Some(map) = spec["files"].as_object() {
            for (path, value) in map {
                files.insert(path.clone(), if value.is_null() { None } else { Some(content(value)) });
            }
        }
        let mut entries = vec![Entry::dir(name)];
        for (path, data) in files {
            if let Some(data) = data {
                entries.push(Entry::file(&format!("{name}/{path}"), data));
            }
        }
        tar_gz_styled(&entries, &style)
    };
    if let Some(keep) = spec["truncate"].as_u64() {
        bytes.truncate(keep as usize);
    }
    bytes
}

fn profile(spec: &Value) -> Profile {
    match spec["profile"].as_str().unwrap_or("publish") {
        "publish" => Profile::Publish,
        "first-party" => Profile::FirstParty,
        "built-tree" => Profile::BuiltTree,
        other => panic!("unknown profile {other}"),
    }
}

fn run(spec: &Value) -> Report {
    let mut options = Options { profile: profile(spec), limits: limits(spec), baseline: None };
    if let Some(base) = spec.get("baseline") {
        // The baseline is the same plugin with its own manifest and files, scanned with the default limits.
        let mut base_spec = base.clone();
        if let Some(map) = base_spec.as_object_mut() {
            map.entry("plugin").or_insert_with(|| spec["plugin"].clone());
            map.entry("profile").or_insert_with(|| spec["profile"].clone());
        }
        let base_report = scan(&build(&base_spec), &Options { profile: profile(&base_spec), ..Options::default() });
        assert_ne!(
            base_report.verdict,
            Verdict::Reject,
            "the baseline of {} was rejected: {:?}",
            spec["name"],
            base_report.findings
        );
        options.baseline = Some(base_report.capabilities);
    }
    scan(&build(spec), &options)
}

fn cases(group: &str) -> Vec<(String, Value)> {
    let mut cases: Vec<(String, Value)> = std::fs::read_dir(corpus_dir().join(group))
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let spec: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            (path.file_stem().unwrap().to_string_lossy().into_owned(), spec)
        })
        .collect();
    cases.sort_by(|a, b| a.0.cmp(&b.0));
    cases
}

fn check_case(file: &str, spec: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    assert_eq!(spec["name"], file, "the name of a case is its file name");
    let report = run(spec);
    let expect = &spec["expect"];
    let wanted = match expect["verdict"].as_str().unwrap() {
        "reject" => Verdict::Reject,
        "review" => Verdict::Review,
        "clean" => Verdict::Clean,
        "not_clean" => Verdict::Review,
        other => panic!("unknown verdict {other}"),
    };
    let not_clean = expect["verdict"] == "not_clean";
    let found: Vec<String> = report.findings.iter().map(|f| format!("{}:{}", f.class.as_str(), f.code)).collect();
    if (not_clean && report.verdict == Verdict::Clean) || (!not_clean && report.verdict != wanted) {
        problems.push(format!("verdict {:?}, expected {wanted:?}", report.verdict));
    }
    for code in expect["codes"].as_array().unwrap() {
        let code = code.as_str().unwrap();
        if !report.findings.iter().any(|finding| finding.code == code) {
            problems.push(format!("missing finding {code}"));
        }
    }
    for class in expect["absent_classes"].as_array().into_iter().flatten() {
        let class = match class.as_str().unwrap() {
            "block" => Class::Block,
            "review" => Class::Review,
            other => panic!("unknown class {other}"),
        };
        if report.of_class(class).next().is_some() {
            problems.push(format!("unexpected {} finding", class.as_str()));
        }
    }
    if expect["no_added"].as_bool().unwrap_or(false) && !report.permissions_added.is_empty() {
        problems.push(format!("capabilities added: {:?}", report.permissions_added));
    }
    for item in expect["added"].as_array().into_iter().flatten() {
        let item = item.as_str().unwrap();
        if !report.permissions_added.iter().any(|added| added.item == item) {
            problems.push(format!("not reported as added: {item}, added: {:?}", report.permissions_added));
        }
    }
    if wanted == Verdict::Reject && report.of_class(Class::Block).next().is_none() {
        problems.push("rejected without a block finding".to_owned());
    }
    // Every report renders, and the markdown cannot carry markup of the archive.
    let markdown = report.to_markdown();
    assert!(
        !markdown.contains('<')
            || markdown.contains("&lt;")
            || !report.findings.iter().any(|f| f.message.contains('<'))
    );
    assert!(report.to_json().is_ok());
    if problems.is_empty() { problems } else { problems.into_iter().chain(Some(format!("found: {found:?}"))).collect() }
}

fn run_group(group: &str, at_least: usize) {
    let cases = cases(group);
    assert!(cases.len() >= at_least, "{group}: {} cases, expected at least {at_least}", cases.len());
    let failures: Vec<String> = cases
        .iter()
        .filter_map(|(file, spec)| {
            let problems = check_case(file, spec);
            (!problems.is_empty()).then(|| format!("{group}/{file}: {}", problems.join("; ")))
        })
        .collect();
    assert!(failures.is_empty(), "{} of {} cases failed:\n{}", failures.len(), cases.len(), failures.join("\n"));
}

#[test]
fn every_rejected_case_is_rejected_with_its_code() {
    run_group("reject", 120);
}

#[test]
fn every_review_case_goes_to_a_human_and_is_not_rejected() {
    run_group("review", 70);
}

#[test]
fn every_clean_case_is_clean() {
    run_group("clean", 20);
}
