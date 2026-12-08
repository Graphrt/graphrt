//! Offline security scan of graphrt plugin archives.
//!
//! One rule engine for three places: the scanner of the plugin marketplace, `graphrt plugin check` on a
//! publisher's machine, and the CI of the first party plugins. The input is the bytes of a `.tar.gz`; the crate
//! opens no file, makes no network call and runs no plugin code. The archive is untrusted: every bound of
//! [`Limits`] is enforced while it is read.
//!
//! ```
//! use graphrt_plugin_scan::{Options, Verdict, scan};
//! let report = scan(b"not an archive", &Options::default());
//! assert_eq!(report.verdict, Verdict::Reject);
//! ```
//!
//! Layers (numbers of the design, `docs/plans/marketplace-publish-security.md` of Graphrt/graphrt-plugins):
//!
//! | # | Layer | Codes |
//! |---|-------|-------|
//! | 1 | Archive and files | `archive.*`, `file.*` |
//! | 2 | Manifest | `manifest.*` |
//! | 4 | Secrets | `secret.*` |
//! | 5 | Lockfile structure | `deps.*` |
//! | 6 | Code patterns | `code.*` |
//! | 7 | Declared against observed | `perm.*` |
//!
//! Layers 3 (malware signatures, YARA) and the advisory part of 5 (OSV) need feeds and run in the scanner
//! service. Their findings use the same [`Finding`] type.

mod archive;
pub mod capability;
mod code;
mod compare;
mod deps;
mod files;
mod finding;
mod fold;
mod host;
mod manifest;
mod options;
mod report;
mod secret;
#[cfg(feature = "testkit")]
pub mod testkit;

use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest, Sha256};

pub use capability::{Added, Capabilities, added, registered_domain};
pub use finding::{Class, Finding};
/// Whether a character is a control, format (bidi, zero width) or separator character, the ones a manifest text
/// must not hold.
#[must_use]
pub fn is_invisible_text_char(ch: char) -> bool {
    manifest::unsafe_text_char_no_markup(ch)
}

pub use compare::{
    COMPARISON_SCHEMA, Comparison, FileFindings, MIN_APPROVED_RULESET, MIN_APPROVED_SCHEMA, VersionChange, compare,
};
pub use manifest::{
    MANIFEST_FILE, permission_problems, runtime_problems, text_findings, text_problems, warning_problem,
};
pub use options::{Limits, Options, Profile};
pub use report::{FileClass, FileReport, REPORT_SCHEMA, RULESET, Report, Stats, Verdict};

use archive::FileEntry;

const DEPENDENCY_DIR: &str = "node_modules";
const LOCKFILE: &str = "package-lock.json";

/// Scans a plugin tarball.
///
/// The result never panics and never fails: an archive that cannot be read is a report with a `block` finding.
#[must_use]
pub fn scan(archive_bytes: &[u8], options: &Options) -> Report {
    let sha256 = manifest::hex(&Sha256::digest(archive_bytes));
    let mut archive = archive::read(archive_bytes, &options.limits);
    let mut findings = std::mem::take(&mut archive.findings);
    let mut stats = Stats {
        archive_bytes: archive_bytes.len() as u64,
        unpacked_bytes: archive.unpacked_bytes,
        entries: archive.entries,
        ..Stats::default()
    };
    let mut complete = !archive.aborted;
    let mut capabilities = Capabilities::default();
    let mut plugin = None;
    let mut version = None;
    let mut file_records: Vec<FileReport> = Vec::new();
    if !archive.aborted {
        let mut context = Context { options, findings: &mut findings, complete: &mut complete };
        if let Some(layout) = context.layout(archive.files) {
            stats.files = layout.files.len();
            let outcome = context.scan_tree(&layout);
            stats.source_files = outcome.source_files;
            file_records = file_records_of(&layout, &outcome.read_as_source);
            capabilities = outcome.capabilities;
            plugin = outcome.plugin;
            version = outcome.version;
        }
    }
    let (permissions_added, baseline_compared) = match &options.baseline {
        Some(baseline) if !archive.aborted => {
            let added = capability::added(baseline, &capabilities);
            baseline_findings(&added, &mut findings);
            (added, true)
        }
        _ => (Vec::new(), false),
    };
    findings.sort_by(|left, right| {
        right
            .class
            .cmp(&left.class)
            .then_with(|| left.code.cmp(&right.code))
            .then_with(|| left.file.cmp(&right.file))
            .then_with(|| left.line.cmp(&right.line))
    });
    let verdict = verdict_of(&findings, complete);
    attach_findings(&mut file_records, &findings);
    Report {
        schema: REPORT_SCHEMA,
        ruleset: RULESET.to_owned(),
        profile: options.profile,
        sha256,
        plugin,
        version,
        verdict,
        complete,
        findings,
        capabilities,
        baseline_compared,
        permissions_added,
        stats,
        files: file_records,
    }
}

/// The record of each file: its hash, its size, how it was read. The findings are attached once they are sorted.
fn file_records_of(layout: &Layout, read_as_source: &BTreeSet<String>) -> Vec<FileReport> {
    let mut records: Vec<FileReport> = layout
        .files
        .iter()
        .map(|file| {
            let fields = top_level_fields(&file.path, &file.data);
            let class = if read_as_source.contains(&file.path) {
                FileClass::Source
            } else if files::binary_kind(&file.data).is_some() {
                FileClass::Binary
            } else {
                match files::kind(&file.path) {
                    files::Kind::Source => FileClass::Source,
                    files::Kind::Data(files::Inert::Json) => FileClass::Json,
                    files::Kind::Data(_) => FileClass::Data,
                    files::Kind::Unclassified => FileClass::Other,
                }
            };
            FileReport {
                path: file.path.clone(),
                sha256: manifest::hex(&Sha256::digest(&file.data)),
                bytes: file.data.len() as u64,
                class,
                findings: Vec::new(),
                fields: fields.as_ref().map(|top| top.fields.clone()),
                version: fields.as_ref().and_then(|top| top.version.clone()),
                root_version: fields.and_then(|top| top.root_version),
            }
        })
        .collect();
    records.sort_by(|left, right| left.path.cmp(&right.path));
    records
}

/// The largest manifest or `package.json` that is read field by field.
const MAX_FIELDS_BYTES: usize = 4 * 1024 * 1024;

/// What `compare` needs of a manifest, a `package.json` or a lockfile.
struct TopFields {
    fields: BTreeMap<String, String>,
    version: Option<String>,
    root_version: Option<String>,
}

/// For the manifest, a `package.json` and `package-lock.json`: the sha256 of each top level field, so that a version bump
/// can be told from any other change. In a lockfile the version of the root package (`packages[""]`) is left out of the
/// hash of `packages` and given as `root_version`.
///
/// The hash of a field is of its value as `serde_json` reads it (white space does not count, an escape and the
/// character it stands for are the same) and of the text of every number in it as written: a parser rounds a number, and
/// two texts that it rounds to the same value (`3e30` and `3.0000000000000003e30`) can be different numbers to the code
/// that reads the file, so the number is not compared as a value.
fn top_level_fields(path: &str, data: &[u8]) -> Option<TopFields> {
    let name = path.rsplit('/').next().unwrap_or(path);
    if path != MANIFEST_FILE && name != "package.json" && name != "package-lock.json" {
        return None;
    }
    if data.len() > MAX_FIELDS_BYTES {
        return None;
    }
    let raw: BTreeMap<String, Box<serde_json::value::RawValue>> = serde_json::from_slice(data).ok()?;
    let mut fields = BTreeMap::new();
    let mut version = None;
    let mut root_version = None;
    for (key, raw_value) in &raw {
        let mut value: serde_json::Value = serde_json::from_str(raw_value.get()).ok()?;
        if key == "version" {
            version = value.as_str().map(str::to_owned);
        }
        if name == "package-lock.json"
            && key == "packages"
            && let Some(serde_json::Value::Object(root)) = value.get_mut("")
        {
            root_version = root.remove("version").and_then(|version| version.as_str().map(str::to_owned));
        }
        // `serde_json` keeps the keys of an object in order, so the text of a value is the same for the same value.
        let mut text = value.to_string();
        for number in number_texts(raw_value.get()) {
            text.push('\u{1}');
            text.push_str(number);
        }
        fields.insert(key.clone(), manifest::hex(&Sha256::digest(text.as_bytes())));
    }
    Some(TopFields { fields, version, root_version })
}

/// The text of each number in JSON text, as written, in order. Strings are skipped.
fn number_texts(json: &str) -> Vec<&str> {
    let bytes = json.as_bytes();
    let mut numbers = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match bytes.get(at) {
            Some(b'"') => {
                at += 1;
                while let Some(byte) = bytes.get(at) {
                    match byte {
                        b'\\' => at += 2,
                        b'"' => break,
                        _ => at += 1,
                    }
                }
                at += 1;
            }
            Some(byte) if byte.is_ascii_digit() || *byte == b'-' => {
                let start = at;
                while bytes
                    .get(at)
                    .is_some_and(|byte| byte.is_ascii_digit() || matches!(byte, b'-' | b'+' | b'.' | b'e' | b'E'))
                {
                    at += 1;
                }
                if let Some(text) = json.get(start..at) {
                    numbers.push(text);
                }
            }
            _ => at += 1,
        }
    }
    numbers
}

/// Puts the index of each finding on the file it is about.
fn attach_findings(records: &mut [FileReport], findings: &[Finding]) {
    let by_path: BTreeMap<String, usize> =
        records.iter().enumerate().map(|(at, record)| (record.path.clone(), at)).collect();
    for (index, finding) in findings.iter().enumerate() {
        if let Some(at) = finding.file.as_ref().and_then(|path| by_path.get(path))
            && let Some(record) = records.get_mut(*at)
        {
            record.findings.push(index);
        }
    }
}

fn verdict_of(findings: &[Finding], complete: bool) -> Verdict {
    if findings.iter().any(|finding| finding.class == Class::Block) {
        Verdict::Reject
    } else if !complete || findings.iter().any(|finding| finding.class == Class::Review) {
        Verdict::Review
    } else {
        Verdict::Clean
    }
}

/// One finding per capability the new version adds (design 4.1), with the codes the design names.
fn baseline_findings(added: &[Added], findings: &mut Vec<Finding>) {
    for item in added {
        let (code, what) = match item.group.as_str() {
            "dependency" if item.item.ends_with("(install script)") => {
                ("deps.install_script", "a dependency that runs an install script")
            }
            "dependency" if item.item.ends_with("(bin)") => {
                ("deps.install_script", "a dependency that installs a command")
            }
            "dependency" => ("deps.new_direct", "a direct dependency or a new major version of one"),
            _ => ("perm.increase", "a capability the last published version did not have"),
        };
        findings.push(Finding::new(code, Class::Review, format!("adds {what}: {}", item.item)));
    }
}

/// The files of the archive under their one top level directory.
struct Layout {
    name: String,
    files: Vec<FileEntry>,
}

struct Context<'a> {
    options: &'a Options,
    findings: &'a mut Vec<Finding>,
    complete: &'a mut bool,
}

struct TreeOutcome {
    capabilities: Capabilities,
    plugin: Option<String>,
    version: Option<String>,
    source_files: usize,
    /// The paths the code rules read.
    read_as_source: BTreeSet<String>,
}

impl Context<'_> {
    /// One top level directory holds everything; its name is the plugin's.
    fn layout(&mut self, files: Vec<FileEntry>) -> Option<Layout> {
        let mut roots: BTreeSet<&str> = BTreeSet::new();
        let mut loose = false;
        for file in &files {
            match file.path.split_once('/') {
                Some((root, _)) => {
                    roots.insert(root);
                }
                None => loose = true,
            }
        }
        if files.is_empty() || loose || roots.len() != 1 {
            let why = if files.is_empty() {
                "the archive holds no files"
            } else if loose {
                "the archive has files outside the plugin directory"
            } else {
                "the archive must hold exactly one top level directory, named like the plugin"
            };
            self.findings.push(Finding::new("archive.layout", Class::Block, why));
            *self.complete = false;
            return None;
        }
        let name = roots.iter().next().map(|root| (*root).to_owned()).unwrap_or_default();
        let prefix = format!("{name}/");
        let files = files
            .into_iter()
            .map(|file| FileEntry {
                path: file.path.strip_prefix(&prefix).unwrap_or(&file.path).to_owned(),
                data: file.data,
            })
            .collect();
        Some(Layout { name, files })
    }

    fn scan_tree(&mut self, layout: &Layout) -> TreeOutcome {
        let profile = self.options.profile;
        let limits = &self.options.limits;
        let by_path: BTreeMap<&str, &[u8]> =
            layout.files.iter().map(|file| (file.path.as_str(), file.data.as_slice())).collect();
        for file in &layout.files {
            files::check(&file.path, &file.data, is_dependency(&file.path), self.findings);
        }
        if profile != Profile::BuiltTree && layout.files.iter().any(|file| is_dependency(&file.path)) {
            self.findings.push(Finding::new(
                "file.dependencies",
                Class::Review,
                "the archive holds a node_modules directory. A submission does not: the marketplace installs the dependencies from the lockfile. Its code is read all the same",
            ));
        }
        let find_file = |path: &str| by_path.get(path).copied();
        let manifest_info = match by_path.get(MANIFEST_FILE) {
            Some(text) if text.len() as u64 <= limits.max_manifest_bytes => {
                manifest::check(text, &layout.name, profile, &find_file, self.findings)
            }
            Some(_) => {
                self.findings.push(
                    Finding::new("manifest.invalid", Class::Block, "the manifest is too large").at(MANIFEST_FILE, None),
                );
                None
            }
            None => {
                self.findings.push(Finding::new(
                    "manifest.missing",
                    Class::Block,
                    format!("the plugin directory has no {MANIFEST_FILE}"),
                ));
                None
            }
        };
        if manifest_info.is_none() {
            *self.complete = false;
        }
        if let Some(info) = &manifest_info
            && profile.community_rules()
            && let Some(entry) = &info.entrypoint
            && !by_path.contains_key(entry.as_str())
        {
            self.findings.push(
                Finding::new(
                    "manifest.runtime",
                    Class::Block,
                    format!("the entrypoint `{entry}` is not in the archive"),
                )
                .at(MANIFEST_FILE, None),
            );
        }
        for file in &layout.files {
            let name = file.path.rsplit('/').next().unwrap_or(&file.path);
            let scanned = profile == Profile::BuiltTree || !is_dependency(&file.path);
            if scanned && files::binary_kind(&file.data).is_none() && !is_lockfile(name) && file.path != "package.json"
            {
                *self.complete &= secret::scan(&file.path, &file.data, self.findings);
            }
        }
        let package_json =
            by_path.get("package.json").copied().filter(|bytes| bytes.len() as u64 <= limits.max_package_json_bytes);
        let lockfile = by_path.get(LOCKFILE).copied().filter(|bytes| bytes.len() as u64 <= limits.max_lockfile_bytes);
        for (name, limit, present, usable) in [
            (
                "package.json",
                limits.max_package_json_bytes,
                by_path.contains_key("package.json"),
                package_json.is_some(),
            ),
            (LOCKFILE, limits.max_lockfile_bytes, by_path.contains_key(LOCKFILE), lockfile.is_some()),
        ] {
            if present && !usable {
                self.findings.push(
                    Finding::new(
                        "manifest.invalid",
                        Class::Block,
                        format!("`{name}` is larger than the {limit} bytes the scan reads"),
                    )
                    .at(name, None),
                );
            }
        }
        let deps = deps::scan(package_json, lockfile);
        self.findings.extend(deps.findings);

        // Every file of the archive ends up in a class the scan understands: JavaScript or TypeScript that parsed,
        // JSON that parsed, data whose form was checked (magic bytes, UTF-8). What is none of those is a finding.
        // A file that a `require` or `import` names is code whatever its extension (Node runs `.txt` as
        // JavaScript), and so is a file of no known kind that a string of the code names.
        let budget =
            std::sync::Arc::new(code::Budget::new(limits.max_ast_nodes, limits.max_scan_millis).with_set_limits(
                limits.max_domains,
                limits.max_env_names,
                limits.max_commands,
                limits.max_mentions,
            ));
        let mut scans: BTreeMap<String, code::FileScan> = BTreeMap::new();
        let mut package_mentions = Mentions::default();
        for file in layout.files.iter().filter(|file| {
            file.path.ends_with("package.json") && file.data.len() as u64 <= limits.max_package_json_bytes
        }) {
            package_mentions.extend(&json_strings(&file.data));
        }
        let mut mentions = package_mentions.clone();
        let mut imported: BTreeSet<String> = BTreeSet::new();
        let mut imported_by_runtime: BTreeSet<String> = BTreeSet::new();
        let mut pending: Vec<&FileEntry> =
            layout.files.iter().filter(|file| files::kind(&file.path) == files::Kind::Source).collect();
        for _ in 0..8 {
            if pending.is_empty() {
                break;
            }
            for file in std::mem::take(&mut pending) {
                if files::binary_kind(&file.data).is_some() || scans.contains_key(&file.path) {
                    continue;
                }
                let mut result = code::scan_file(&file.path, &file.data, limits.max_source_bytes, &budget);
                mentions.extend(&result.mentions);
                let directory = file.path.rsplit_once('/').map_or("", |(directory, _)| directory);
                for target in &result.import_targets {
                    let found_files = if target.starts_with('/') || target.starts_with("file:") {
                        Vec::new()
                    } else {
                        resolve_import(directory, target, &by_path)
                    };
                    if found_files.is_empty() {
                        // The file is not in the archive. The plugin can write it while it runs (from its input, or
                        // from the network) and load it as code, so what the import runs is not known.
                        result.can_load_code = true;
                        result.observed.insert("dynamic.require");
                        result.findings.push(
                            Finding::new(
                                "code.import_missing",
                                Class::Review,
                                format!(
                                    "`{}` imports `{}`, which is not a file of the archive, so the code it runs is not known",
                                    file.path,
                                    target.chars().take(120).collect::<String>()
                                ),
                            )
                            .at(&file.path, None),
                        );
                    }
                    for found in found_files {
                        if !is_test_path(&file.path) {
                            imported_by_runtime.insert(found.clone());
                        }
                        imported.insert(found);
                    }
                }
                scans.insert(file.path.clone(), result);
            }
            pending = layout
                .files
                .iter()
                .filter(|file| {
                    let kind = files::kind(&file.path);
                    !scans.contains_key(&file.path)
                        && files::binary_kind(&file.data).is_none()
                        && !file.data.contains(&0)
                        && ((imported.contains(&file.path) && kind != files::Kind::Data(files::Inert::Json))
                            || (kind == files::Kind::Unclassified && mentions.names(&file.path)))
                })
                .collect();
        }
        for file in &layout.files {
            if scans.contains_key(&file.path) || files::binary_kind(&file.data).is_some() {
                continue;
            }
            if manifest::is_document(&file.path)
                && let Ok(text) = std::str::from_utf8(&file.data)
            {
                // A README is read by people and shown in the catalog: its text is held to the rules of the manifest's.
                self.findings.extend(manifest::document_findings(&file.path, text));
            }
            let ext = files::extension(&file.path);
            let problem = match files::kind(&file.path) {
                files::Kind::Data(inert) if files::inert_ok(inert, &ext, &file.data, limits.max_lockfile_bytes) => {
                    continue;
                }
                files::Kind::Data(files::Inert::Json) => {
                    Some(("file.invalid", "is not valid JSON, or is too large to read"))
                }
                files::Kind::Data(_) => Some(("file.type_mismatch", "is not what its name says it is")),
                files::Kind::Unclassified => Some((
                    "file.unclassified",
                    "is a kind of file the scan does not read, so what it does is not known",
                )),
                files::Kind::Source => Some(("code.unparsed", "could not be read as source")),
            };
            let Some((code, what)) = problem else { continue };
            let class =
                if profile == Profile::FirstParty && code == "file.unclassified" { Class::Info } else { Class::Review };
            if class == Class::Review {
                *self.complete = false;
            }
            self.findings.push(Finding::new(code, class, format!("`{}` {what}", file.path)).at(&file.path, None));
        }

        // A test that nothing runs does not count, unless something in the plugin can run code that is not in
        // the file it is written in (a computed import, an eval, a worker, a command that is not a literal).
        let loader_anywhere = scans.iter().any(|(path, scan)| !is_test_path(path) && scan.can_load_code);
        let mut observed: BTreeSet<&'static str> = BTreeSet::new();
        let mut domains = BTreeSet::new();
        let mut env_names = BTreeSet::new();
        let mut commands = BTreeSet::new();
        let (mut uses_secrets, mut uses_files) = (false, false);
        let source_files = scans.len();
        let read_as_source: BTreeSet<String> = scans.keys().cloned().collect();
        let mut runtime_mentions = package_mentions.clone();
        for (path, scan) in &scans {
            if !is_test_path(path) {
                runtime_mentions.extend(&scan.mentions);
            }
        }
        for (path, result) in scans {
            *self.complete &= !result.incomplete;
            let test_only = is_test_path(&path)
                && !loader_anywhere
                && !runtime_mentions.names(&path)
                && !imported_by_runtime.contains(&path);
            if test_only {
                // A test no file of the plugin names: it does not run with the plugin, so what it does is not a
                // capability and its `review` findings are notes. A `block` still blocks.
                self.findings.extend(result.findings.into_iter().map(|mut finding| {
                    if finding.class == Class::Review {
                        finding.class = Class::Info;
                        finding.message.push_str(" (a test that nothing in the plugin loads)");
                    }
                    finding
                }));
                continue;
            }
            self.findings.extend(result.findings);
            observed.extend(result.observed);
            domains.extend(result.domains);
            env_names.extend(result.env_names);
            commands.extend(result.commands);
            uses_secrets |= result.uses_secrets;
            uses_files |= result.uses_files;
        }
        let capabilities = build_capabilities(manifest_info.as_ref(), &observed, domains, commands, deps.capabilities);
        if let Some(info) = &manifest_info {
            declared_against_observed(info, &observed, &env_names, uses_secrets, uses_files, self.findings);
        }
        TreeOutcome {
            capabilities,
            plugin: manifest_info.as_ref().map(|info| info.name.clone()).filter(|name| !name.is_empty()),
            version: by_path
                .get(MANIFEST_FILE)
                .filter(|text| text.len() as u64 <= limits.max_manifest_bytes)
                .and_then(|text| manifest_version(text)),
            source_files,
            read_as_source,
        }
    }
}

/// The string constants of the code that can name a file. Looked up by the keys a path can be named by, so that
/// a thousand files and ten thousand strings do not cost ten million comparisons.
#[derive(Clone, Default)]
struct Mentions {
    exact: BTreeSet<String>,
    /// Strings that name a directory: they hold a `/` or are one of the places tests live.
    directories: Vec<String>,
}

impl Mentions {
    fn add(&mut self, raw: &str) {
        let text = raw.split(['?', '#']).next().unwrap_or("");
        let text = text.trim_start_matches("./").trim_start_matches("../").trim_end_matches('/');
        if text.len() < 3 || text.contains(' ') {
            return;
        }
        if (text.contains('/') || matches!(text, "test" | "tests" | "__tests__" | "spec" | "__mocks__"))
            && self.directories.len() < 2000
        {
            self.directories.push(text.to_owned());
        }
        self.exact.insert(text.to_owned());
    }

    fn extend<'a>(&mut self, raws: impl IntoIterator<Item = &'a String>) {
        for raw in raws {
            self.add(raw);
        }
    }

    /// Whether a string names the file: its path, a trailing part of it (`w.mjs`, `lib/w.mjs`), the same without
    /// the extension or as the index of a directory, or a directory it is in.
    fn names(&self, path: &str) -> bool {
        let mut start = 0;
        loop {
            let tail = path.get(start..).unwrap_or("");
            if self.exact.contains(tail) {
                return true;
            }
            for ext in [".mjs", ".js", ".cjs", ".json"] {
                if let Some(bare) = tail.strip_suffix(ext)
                    && self.exact.contains(bare)
                {
                    return true;
                }
            }
            for index in ["/index.mjs", "/index.js"] {
                if let Some(bare) = tail.strip_suffix(index)
                    && self.exact.contains(bare)
                {
                    return true;
                }
            }
            match path.get(start..).and_then(|rest| rest.find('/')) {
                Some(at) => start += at + 1,
                None => break,
            }
        }
        self.directories.iter().any(|dir| path.starts_with(&format!("{dir}/")) || path.contains(&format!("/{dir}/")))
    }
}

/// The files of the archive a relative `require` or `import` can load: the path itself, with the extensions Node
/// tries, the index of a directory and the `main` of a `package.json` in it.
fn resolve_import(directory: &str, import: &str, files: &BTreeMap<&str, &[u8]>) -> Vec<String> {
    let mut found = Vec::new();
    let Some(base) = join_path(directory, import) else { return found };
    let mut candidates = vec![base.clone()];
    for ext in [".js", ".json", ".node", ".mjs", ".cjs", ".ts", ".mts", ".cts"] {
        candidates.push(format!("{base}{ext}"));
    }
    if let Some(manifest) = files.get(format!("{base}/package.json").as_str())
        && let Ok(value) = serde_json::from_slice::<serde_json::Value>(manifest)
        && let Some(main) = value.get("main").and_then(serde_json::Value::as_str)
        && let Some(main) = join_path(&base, main)
    {
        candidates.push(main.clone());
        for ext in [".js", ".json", ".mjs", ".cjs"] {
            candidates.push(format!("{main}{ext}"));
        }
    }
    for index in ["index.js", "index.mjs", "index.cjs", "index.json"] {
        candidates.push(format!("{base}/{index}"));
    }
    for candidate in candidates {
        if files.contains_key(candidate.as_str()) && !found.contains(&candidate) {
            found.push(candidate);
        }
    }
    found
}

/// `directory` and a relative `path`, without `.` and `..`. `None` when it leaves the plugin.
fn join_path(directory: &str, path: &str) -> Option<String> {
    let mut parts: Vec<&str> = if directory.is_empty() { Vec::new() } else { directory.split('/').collect() };
    for part in path.split(['?', '#']).next().unwrap_or("").split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

/// A test file by its place or its name.
fn is_test_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let stem = name.split('.').next().unwrap_or("");
    path.split('/').any(|segment| matches!(segment, "test" | "tests" | "__tests__" | "spec" | "__mocks__"))
        || name.contains(".test.")
        || name.contains(".spec.")
        || ["-test", "-tests", "-testing", "_test", "_tests"].iter().any(|suffix| stem.ends_with(suffix))
}

/// Every string of a JSON file (`main`, `imports`, `exports`, `bin`, `files` name files).
fn json_strings(bytes: &[u8]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(bytes) else { return out };
    // What npm runs on the developer's machine (`scripts`, `devDependencies`) does not run with the plugin.
    if let Some(map) = value.as_object_mut() {
        for key in ["scripts", "devDependencies", "description", "keywords"] {
            map.remove(key);
        }
    }
    let mut stack = vec![&value];
    while let Some(value) = stack.pop() {
        match value {
            serde_json::Value::String(text) if out.len() < 10_000 => {
                out.insert(text.chars().take(300).collect());
            }
            serde_json::Value::Array(items) => stack.extend(items.iter()),
            serde_json::Value::Object(map) => {
                for key in map.keys() {
                    if out.len() < 10_000 {
                        out.insert(key.chars().take(300).collect());
                    }
                }
                stack.extend(map.values());
            }
            _ => {}
        }
    }
    out
}

fn is_dependency(path: &str) -> bool {
    path.split('/').any(|segment| segment == DEPENDENCY_DIR)
}

fn is_lockfile(name: &str) -> bool {
    matches!(name, "package-lock.json" | "npm-shrinkwrap.json" | "yarn.lock" | "pnpm-lock.yaml")
}

fn manifest_version(text: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(text).ok()?;
    value.get("version").and_then(serde_json::Value::as_str).map(str::to_owned)
}

fn build_capabilities(
    info: Option<&manifest::ManifestInfo>,
    observed: &BTreeSet<&'static str>,
    domains: BTreeSet<String>,
    commands: BTreeSet<String>,
    dependencies: capability::DependencyCapabilities,
) -> Capabilities {
    let mut capabilities = Capabilities {
        observed: observed.iter().map(|kind| (*kind).to_owned()).collect(),
        domains,
        commands,
        dependencies,
        ..Capabilities::default()
    };
    if let Some(info) = info {
        capabilities.manifest = capability::ManifestCapabilities {
            network: info.network,
            secrets: info.secrets,
            env: info.env.clone(),
            files: info.files.clone(),
        };
        capabilities.exec = capability::ExecCapabilities {
            runtime: info.runtime.clone(),
            command: info.command.clone(),
            args: info.args.clone(),
            entrypoint: info.entrypoint.clone(),
        };
    }
    capabilities
}

/// Layer 7: the manifest against what the code does.
fn declared_against_observed(
    info: &manifest::ManifestInfo,
    observed: &BTreeSet<&'static str>,
    env_names: &BTreeSet<String>,
    uses_secrets: bool,
    uses_files: bool,
    findings: &mut Vec<Finding>,
) {
    let net = observed.contains("net.http") || observed.contains("net.raw");
    if net && !info.network {
        findings.push(
            Finding::new(
                "perm.undeclared_network",
                Class::Review,
                "the code talks to the network but `permissions.network` is not true",
            )
            .at(MANIFEST_FILE, None),
        );
    }
    if info.secrets && !uses_secrets {
        findings.push(
            Finding::new(
                "perm.unused_secrets",
                Class::Review,
                "`permissions.secrets` is true but the code never reads the secrets of the request",
            )
            .at(MANIFEST_FILE, None),
        );
    }
    if !info.files.is_empty() && !uses_files {
        findings.push(
            Finding::new(
                "perm.unused_files",
                Class::Info,
                "`permissions.files` is declared but the code never handles file values",
            )
            .at(MANIFEST_FILE, None),
        );
    }
    let class = if net { Class::Review } else { Class::Info };
    if !observed.contains("env.enum") {
        let undeclared: Vec<&String> = env_names.iter().filter(|name| !info.env.contains(*name)).collect();
        if !undeclared.is_empty() {
            let names: Vec<&str> = undeclared.iter().take(5).map(|name| name.as_str()).collect();
            findings.push(
                Finding::new(
                    "perm.undeclared_env",
                    class,
                    format!(
                        "the code reads {} which `permissions.env` does not list, so the host will not pass them",
                        names.join(", ")
                    ),
                )
                .at(MANIFEST_FILE, None),
            );
        }
    }
}
