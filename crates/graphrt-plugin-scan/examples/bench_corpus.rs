//! Measures `graphrt-plugin-scan` on a corpus and prints a markdown table.
//!
//! ```text
//! cargo run --release -p graphrt-plugin-scan --features testkit --example bench_corpus -- [PLUGINS_DIR]
//! ```
//!
//! With a directory of plugin folders (a checkout of Graphrt/graphrt-plugins, then optionally `publish` or `first-party`, the default) every
//! folder is packed the way `graphrt plugin publish` packs it (no `node_modules`, no dotfiles) and scanned, and
//! the run reports the findings per rule. Without one only the synthetic cases run. The synthetic cases are
//! the sizes that matter for the bounds: a plugin of three files, a large source tree, an archive at the size
//! limit and the bombs.

#![allow(
    clippy::print_stdout,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::cast_precision_loss
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use graphrt_plugin_scan::testkit::{BASE_PLUGIN_SOURCE, Content, Entry, base_manifest, tar_gz};
use graphrt_plugin_scan::{Class, Options, Profile, Verdict, scan};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = args.first().map(PathBuf::from);
    let profile = match args.get(1).map(String::as_str) {
        Some("publish") => Profile::Publish,
        _ => Profile::FirstParty,
    };
    println!("### Synthetic cases\n");
    println!("| Case | Archive | Unpacked | Time | Verdict |\n|---|---|---|---|---|");
    // BENCH_CASE=text runs the synthetic cases whose name holds the text (to measure the memory of one).
    let only = std::env::var("BENCH_CASE").ok();
    for (name, build) in synthetic() {
        if only.as_ref().is_some_and(|only| !name.contains(only.as_str())) {
            continue;
        }
        let bytes = build();
        let (report, time) = time_scan(&bytes, &Options::default(), 3);
        println!(
            "| {name} | {} | {} | {} | {} |",
            size(bytes.len() as u64),
            size(report.stats.unpacked_bytes),
            ms(time),
            report.verdict.as_str()
        );
    }
    if let Some(dir) = dir.filter(|_| only.is_none()) {
        println!();
        plugins(&dir, profile);
    }
}

type Case = (&'static str, Box<dyn Fn() -> Vec<u8>>);

/// The synthetic cases, built when asked for so that one can be measured alone.
fn synthetic() -> Vec<Case> {
    let manifest = serde_json::to_string_pretty(&base_manifest("acme")).unwrap();
    let small_manifest = manifest.clone();
    let random_manifest = manifest.clone();
    vec![
        (
            "a plugin of two files",
            Box::new(move || {
                tar_gz(&[
                    Entry::dir("acme"),
                    Entry::file("acme/graphrt-plugin.json", small_manifest.as_str()),
                    Entry::file("acme/plugin.mjs", BASE_PLUGIN_SOURCE),
                ])
            }),
        ),
        ("40 MiB of JavaScript in 40 files", Box::new(|| big_source(40, 1))),
        (
            "250 MiB in 1000 files of 256 KiB (the biggest source the parser reads)",
            Box::new(|| big_source_files(1000, 250 * 1024)),
        ),
        ("nesting: 250 KiB of `(`", Box::new(|| single_source(&"(".repeat(250 * 1024)))),
        ("nesting: 250 KiB of `a?b:`", Box::new(|| single_source(&"a?b:".repeat(250 * 1024 / 4)))),
        ("16 MiB lockfile padded with numbers", Box::new(padded_lockfile)),
        ("2 MiB manifest padded with strings", Box::new(padded_manifest)),
        ("60 MiB of random data in 2 files", Box::new(move || random_archive(&random_manifest, 2, 30 * 1024 * 1024))),
        (
            "bomb: 1 GiB of zeros",
            Box::new(|| {
                tar_gz(&[Entry::dir("acme"), Entry::file("acme/zeros", Content::Repeat { byte: 0, count: 1 << 30 })])
            }),
        ),
        (
            "bomb: 300000 entries",
            Box::new(|| {
                let mut many = vec![Entry::dir("acme")];
                many.extend((0..300_000).map(|n| Entry::dir(&format!("acme/d{n}"))));
                tar_gz(&many)
            }),
        ),
    ]
}

fn single_source(source: &str) -> Vec<u8> {
    let manifest = serde_json::to_string_pretty(&base_manifest("acme")).unwrap();
    tar_gz(&[
        Entry::dir("acme"),
        Entry::file("acme/graphrt-plugin.json", manifest.as_str()),
        Entry::file("acme/plugin.mjs", source),
    ])
}

/// `files` source files of `size` bytes each, of ordinary statements.
fn big_source_files(files: usize, size: usize) -> Vec<u8> {
    let manifest = serde_json::to_string_pretty(&base_manifest("acme")).unwrap();
    let mut entries = vec![
        Entry::dir("acme"),
        Entry::file("acme/graphrt-plugin.json", manifest.as_str()),
        Entry::file("acme/plugin.mjs", BASE_PLUGIN_SOURCE),
    ];
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    for file in 0..files {
        let mut text = String::new();
        while text.len() < size {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let n = seed % 1_000_000;
            text.push_str(&format!("export async function handler{n}(input, ctx) {{\n  const value = input.items?.[{}].name ?? `item-${{ctx.id}}`;\n  if (/^[a-z]+{n}$/.test(value)) {{ return {{ ok: true, id: '{seed:x}' }}; }}\n  return {{ ok: false, reason: \"bad value {n}\" }};\n}}\n", n % 7));
        }
        entries.push(Entry::file(&format!("acme/lib/part{file}.mjs"), text.as_str()));
    }
    tar_gz(&entries)
}

fn random_numbers(count: usize) -> String {
    let mut state = 12345_u64;
    (0..count)
        .map(|_| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            format!("{},", (state >> 33) % 100_000)
        })
        .collect()
}

fn padded_lockfile() -> Vec<u8> {
    let manifest = serde_json::to_string_pretty(&base_manifest("acme")).unwrap();
    let lock = format!("{{\"lockfileVersion\":3,\"packages\":{{}},\"x\":[{}0]}}", random_numbers(2_600_000));
    tar_gz(&[
        Entry::dir("acme"),
        Entry::file("acme/graphrt-plugin.json", manifest.as_str()),
        Entry::file("acme/plugin.mjs", BASE_PLUGIN_SOURCE),
        Entry::file("acme/package.json", "{\"name\":\"acme\"}"),
        Entry::file("acme/package-lock.json", lock.as_str()),
    ])
}

fn padded_manifest() -> Vec<u8> {
    let mut manifest = base_manifest("acme");
    let pad: Vec<String> = random_numbers(60_000).split(',').map(str::to_owned).collect();
    manifest["x"] = serde_json::json!(pad);
    let text = serde_json::to_string(&manifest).unwrap();
    tar_gz(&[
        Entry::dir("acme"),
        Entry::file("acme/graphrt-plugin.json", text.as_str()),
        Entry::file("acme/plugin.mjs", BASE_PLUGIN_SOURCE),
    ])
}

/// `mib` MiB of plausible plugin code split over `mib` files, `reps` times the same text.
fn big_source(mib: usize, reps: usize) -> Vec<u8> {
    let manifest = serde_json::to_string_pretty(&base_manifest("acme")).unwrap();
    let mut entries = vec![
        Entry::dir("acme"),
        Entry::file("acme/graphrt-plugin.json", manifest.as_str()),
        Entry::file("acme/plugin.mjs", BASE_PLUGIN_SOURCE),
    ];
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    for file in 0..mib * reps {
        let mut text = String::new();
        while text.len() < 1024 * 1024 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let n = seed % 1_000_000;
            text.push_str(&format!(
                "export async function handler{n}(input, ctx) {{\n  // step {n}\n  const value = input.items?.[{}].name ?? `item-${{ctx.id}}`;\n  if (/^[a-z]+{n}$/.test(value)) {{ return {{ ok: true, id: '{seed:x}', url: 'https://api{}.example-host.io/v1/{n}' }}; }}\n  return {{ ok: false, reason: \"bad value {n}\" }};\n}}\n",
                n % 7,
                n % 5
            ));
        }
        entries.push(Entry::file(&format!("acme/lib/part{file}.mjs"), text.as_str()));
    }
    tar_gz(&entries)
}

fn random_archive(manifest: &str, files: usize, bytes: usize) -> Vec<u8> {
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut entries = vec![
        Entry::dir("acme"),
        Entry::file("acme/graphrt-plugin.json", manifest),
        Entry::file("acme/plugin.mjs", BASE_PLUGIN_SOURCE),
    ];
    for index in 0..files {
        let data: Vec<u8> = (0..bytes)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8
            })
            .collect();
        entries.push(Entry::file(&format!("acme/model{index}.dat"), Content::Bytes(data)));
    }
    tar_gz(&entries)
}

fn time_scan(bytes: &[u8], options: &Options, reps: usize) -> (graphrt_plugin_scan::Report, Duration) {
    let mut best = Duration::MAX;
    let mut report = scan(bytes, options);
    for _ in 0..reps {
        let start = Instant::now();
        report = scan(bytes, options);
        best = best.min(start.elapsed());
    }
    (report, best)
}

fn plugins(dir: &Path, profile: Profile) {
    let mut folders: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.join("graphrt-plugin.json").is_file())
        .collect();
    folders.sort();
    let mut times = Vec::new();
    let (mut bytes_total, mut unpacked_total) = (0_u64, 0_u64);
    let mut verdicts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut relaxed_clean = 0;
    let mut by_code: BTreeMap<String, (Class, usize, Vec<String>, String)> = BTreeMap::new();
    let mut by_plugin: BTreeMap<String, std::collections::BTreeSet<String>> = BTreeMap::new();
    for folder in &folders {
        let name = folder.file_name().unwrap().to_string_lossy().into_owned();
        let bytes = pack(folder, &name);
        let (report, time) = time_scan(&bytes, &Options { profile, ..Options::default() }, 3);
        times.push(time);
        if !report.findings.iter().any(|finding| {
            finding.class != Class::Info && !matches!(finding.code.as_str(), "code.dynamic_member" | "code.net_dynamic")
        }) && report.complete
        {
            relaxed_clean += 1;
        }
        bytes_total += bytes.len() as u64;
        unpacked_total += report.stats.unpacked_bytes;
        *verdicts.entry(report.verdict.as_str()).or_default() += 1;
        // `BENCH_SHOW=code.indirect` lists every finding of that code with its place.
        if let Ok(show) = std::env::var("BENCH_SHOW") {
            for finding in report.findings.iter().filter(|finding| finding.code == show) {
                println!(
                    "SHOW {name}/{}:{} {}",
                    finding.file.as_deref().unwrap_or(""),
                    finding.line.unwrap_or(0),
                    finding.message
                );
            }
        }
        for finding in report.findings.iter().filter(|finding| finding.class != Class::Info) {
            let entry = by_code.entry(finding.code.clone()).or_insert((finding.class, 0, Vec::new(), String::new()));
            if entry.3.is_empty() {
                entry.3 = format!(
                    "{}:{} {}",
                    finding.file.as_deref().unwrap_or("-"),
                    finding.line.unwrap_or(0),
                    finding.message
                );
            }
            entry.1 += 1;
            by_plugin.entry(finding.code.clone()).or_default().insert(name.clone());
            if entry.2.len() < 6 && !entry.2.contains(&name) {
                entry.2.push(name.clone());
            }
        }
        if report.verdict == Verdict::Reject {
            for finding in report.findings.iter().filter(|finding| finding.class == Class::Block) {
                println!(
                    "BLOCK {name}: {} {}:{} {}",
                    finding.code,
                    finding.file.as_deref().unwrap_or("-"),
                    finding.line.unwrap_or(0),
                    finding.message
                );
            }
        }
    }
    times.sort();
    let at = |q: f64| times[((times.len() as f64 * q).ceil() as usize).clamp(1, times.len()) - 1];
    println!("### Plugins of {} with the `{}` profile\n", dir.display(), profile.as_str());
    println!("{} plugins, {} packed, {} unpacked.\n", folders.len(), size(bytes_total), size(unpacked_total));
    println!("| Time per plugin | p50 | p95 | max | total |\n|---|---|---|---|---|");
    println!(
        "| scan | {} | {} | {} | {} |\n",
        ms(at(0.5)),
        ms(at(0.95)),
        ms(*times.last().unwrap()),
        ms(times.iter().sum())
    );
    println!("Verdicts: {verdicts:?}\n");
    if std::env::var("BENCH_COMPARE").is_ok() {
        compare_updates(&folders, profile);
    }
    println!(
        "Without `code.dynamic_member` and `code.net_dynamic` the clean ones would be {relaxed_clean} of {}.\n",
        folders.len()
    );
    println!("| Finding | Class | Findings | Plugins | Examples |\n|---|---|---|---|---|");
    for (code, (class, count, examples, _)) in &by_code {
        println!(
            "| `{code}` | {} | {count} | {} | {} |",
            class.as_str(),
            plugins_with(&by_plugin, code),
            examples.join(", ")
        );
    }
    println!();
    for (code, (_, _, _, sample)) in &by_code {
        println!("- `{code}` first at {sample}");
    }
}

fn pack(folder: &Path, name: &str) -> Vec<u8> {
    pack_edited(folder, name, &|_, data| data)
}

/// The plugin packed with `edit` applied to the bytes of each file (by its path).
fn pack_edited(folder: &Path, name: &str, edit: &dyn Fn(&str, Vec<u8>) -> Vec<u8>) -> Vec<u8> {
    let mut files = Vec::new();
    collect(folder, folder, &mut files);
    files.sort();
    let mut entries = vec![Entry::dir(name)];
    entries.extend(files.iter().map(|relative| {
        let data = edit(relative, std::fs::read(folder.join(relative)).unwrap());
        Entry::file(&format!("{name}/{relative}"), Content::Bytes(data))
    }));
    tar_gz(&entries)
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap().filter_map(Result::ok) {
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.starts_with('.') || file_name == "node_modules" {
            continue;
        }
        if path.is_dir() {
            collect(root, &path, out);
        } else if path.is_file() {
            out.push(path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
        }
    }
}

fn size(bytes: u64) -> String {
    if bytes >= 1 << 20 {
        format!("{:.1} MiB", bytes as f64 / f64::from(1 << 20))
    } else {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    }
}

fn ms(time: Duration) -> String {
    format!("{:.2} ms", time.as_secs_f64() * 1000.0)
}

fn plugins_with(by_plugin: &BTreeMap<String, std::collections::BTreeSet<String>>, code: &str) -> usize {
    by_plugin.get(code).map_or(0, std::collections::BTreeSet::len)
}

/// `BENCH_COMPARE=1`: for each plugin, the scan of today is the approved version and a small update is the new one:
/// one comment added to the entry file (code), the patch number of the manifest (version) and a line added to the README
/// (document). Prints how many of them the automatic path takes.
fn compare_updates(folders: &[PathBuf], profile: Profile) {
    let (mut code, mut version, mut readme, mut readmes, mut without_sink) = (0, 0, 0, 0, 0);
    let mut why: BTreeMap<String, usize> = BTreeMap::new();
    for folder in folders {
        let name = folder.file_name().unwrap().to_string_lossy().into_owned();
        let options = Options { profile, ..Options::default() };
        let approved_bytes = pack(folder, &name);
        let approved = scan(&approved_bytes, &options);
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(folder.join("graphrt-plugin.json")).unwrap()).unwrap();
        let entry =
            manifest["args"].as_array().and_then(|args| args.first()).and_then(|arg| arg.as_str()).map(str::to_owned);
        let entry = entry.filter(|entry| folder.join(entry).is_file());
        let Some(entry) = entry else { continue };
        let new = scan(
            &pack_edited(folder, &name, &|path, mut data| {
                if path == entry {
                    data.extend_from_slice(b"\n// an edit\n");
                }
                data
            }),
            &options,
        );
        let answer = graphrt_plugin_scan::compare(&approved, &approved.sha256, &new);
        if answer.eligible {
            code += 1;
        } else {
            for reason in answer.reasons.iter().take(1) {
                let kind = if reason.contains("dynamic sink") { "a dynamic sink" } else { "another reason" };
                *why.entry(kind.to_owned()).or_default() += 1;
            }
        }
        if !approved.findings.iter().any(|finding| {
            finding.class != Class::Info && !graphrt_plugin_scan::SAFE_FINDING_CODES.contains(&finding.code.as_str())
        }) {
            without_sink += 1;
        }
        let bumped = scan(
            &pack_edited(folder, &name, &|path, data| {
                if path != "graphrt-plugin.json" {
                    return data;
                }
                let mut value: serde_json::Value = serde_json::from_slice(&data).unwrap();
                value["version"] = serde_json::json!("999.0.0");
                serde_json::to_vec_pretty(&value).unwrap()
            }),
            &options,
        );
        if graphrt_plugin_scan::compare(&approved, &approved.sha256, &bumped).eligible {
            version += 1;
        }
        if folder.join("README.md").is_file() {
            readmes += 1;
            let edited = scan(
                &pack_edited(folder, &name, &|path, mut data| {
                    if path == "README.md" {
                        data.extend_from_slice(b"\nAnother line.\n");
                    }
                    data
                }),
                &options,
            );
            if graphrt_plugin_scan::compare(&approved, &approved.sha256, &edited).eligible {
                readme += 1;
            }
        }
    }
    println!(
        "### The automatic path on a small update ({} plugins, the scan of today is the approved version)\n",
        folders.len()
    );
    println!("- code (a comment added to the entry file): {code} eligible");
    println!("- plugins whose report has no dynamic sink: {without_sink}");
    println!("- not eligible for code, by the first reason: {why:?}");
    println!("- version (the manifest says 999.0.0): {version} eligible");
    println!("- document (a line added to README.md, {readmes} plugins have one): {readme} eligible\n");
}
