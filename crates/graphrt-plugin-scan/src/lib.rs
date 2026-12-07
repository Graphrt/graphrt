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
mod deps;
mod files;
mod finding;
mod lexer;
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
pub use manifest::{MANIFEST_FILE, permission_problems, runtime_problems, text_problems, warning_problem};
pub use options::{Limits, Options, Profile};
pub use report::{REPORT_SCHEMA, RULESET, Report, Stats, Verdict};

use archive::FileEntry;

const DEPENDENCY_DIR: &str = "node_modules";
const SOURCE_EXTENSIONS: [&str; 3] = ["js", "mjs", "cjs"];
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
    if !archive.aborted {
        let mut context = Context { options, findings: &mut findings, complete: &mut complete };
        if let Some(layout) = context.layout(archive.files) {
            stats.files = layout.files.len();
            let outcome = context.scan_tree(&layout);
            stats.source_files = outcome.source_files;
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
        let by_path: BTreeMap<&str, &[u8]> =
            layout.files.iter().map(|file| (file.path.as_str(), file.data.as_slice())).collect();
        let in_scope = |path: &str| profile == Profile::BuiltTree || !is_dependency(path);
        for file in &layout.files {
            files::check(&file.path, &file.data, is_dependency(&file.path), self.findings);
        }
        let find_file = |path: &str| by_path.get(path).copied();
        let manifest_info = match by_path.get(MANIFEST_FILE) {
            Some(text) if text.len() as u64 <= self.options.limits.max_json_bytes => {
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
            if in_scope(&file.path)
                && files::looks_like_text(&file.data)
                && !is_lockfile(name)
                && file.path != "package.json"
            {
                secret::scan(&file.path, &file.data, self.findings);
            }
        }
        let deps = deps::scan(by_path.get("package.json").copied(), by_path.get(LOCKFILE).copied());
        self.findings.extend(deps.findings);
        let mut observed: BTreeSet<&'static str> = BTreeSet::new();
        let mut domains = BTreeSet::new();
        let mut env_names = BTreeSet::new();
        let (mut uses_secrets, mut uses_files) = (false, false);
        let mut scans: Vec<(String, code::FileScan)> = Vec::new();
        for file in &layout.files {
            if !SOURCE_EXTENSIONS.contains(&files::extension(&file.path).as_str())
                || !in_scope(&file.path)
                || files::binary_kind(&file.data).is_some()
            {
                continue;
            }
            if file.data.len() as u64 > self.options.limits.max_source_bytes {
                self.findings.push(
                    Finding::new(
                        "code.too_large",
                        Class::Review,
                        format!(
                            "`{}` is {} bytes, more than the {} the code rules read, so it was not analysed",
                            file.path,
                            file.data.len(),
                            self.options.limits.max_source_bytes
                        ),
                    )
                    .at(&file.path, None),
                );
                *self.complete = false;
                continue;
            }
            scans.push((file.path.clone(), code::scan_file(&file.path, &file.data)));
        }
        let source_files = scans.len();
        let entrypoint = manifest_info.as_ref().and_then(|info| info.entrypoint.as_deref());
        let reached = reachable(entrypoint, &scans);
        for (path, result) in scans {
            *self.complete &= !result.incomplete;
            if reached.contains(&path) {
                self.findings.extend(result.findings);
                observed.extend(result.observed);
                domains.extend(result.domains);
                env_names.extend(result.env_names);
                uses_secrets |= result.uses_secrets;
                uses_files |= result.uses_files;
            } else {
                // Not run by the plugin as it starts (a test, a dead file): what it does is not a capability and
                // a pattern with an honest use is only noted. A `block` still blocks.
                self.findings.extend(result.findings.into_iter().map(|mut finding| {
                    if finding.class == Class::Review {
                        finding.class = Class::Info;
                        finding.message.push_str(" (not reached from the entrypoint)");
                    }
                    finding
                }));
            }
        }
        let capabilities = build_capabilities(manifest_info.as_ref(), &observed, domains, deps.capabilities);
        if let Some(info) = &manifest_info {
            declared_against_observed(info, &observed, &env_names, uses_secrets, uses_files, self.findings);
        }
        TreeOutcome {
            capabilities,
            plugin: manifest_info.as_ref().map(|info| info.name.clone()).filter(|name| !name.is_empty()),
            version: by_path.get(MANIFEST_FILE).and_then(|text| manifest_version(text)),
            source_files,
        }
    }
}

/// The source files the plugin runs: those the entrypoint imports, directly or not, by a relative path. Without an
/// entrypoint (a plugin that is not Node), with a dependency tree, or when a file loads a module by a computed
/// name, every file counts.
fn reachable(entrypoint: Option<&str>, scans: &[(String, code::FileScan)]) -> BTreeSet<String> {
    let everything = || scans.iter().map(|(path, _)| path.clone()).collect::<BTreeSet<_>>();
    let Some(entrypoint) = entrypoint else { return everything() };
    let by_path: BTreeMap<&str, &code::FileScan> = scans.iter().map(|(path, scan)| (path.as_str(), scan)).collect();
    let mut reached: BTreeSet<String> =
        scans.iter().filter(|(path, _)| is_dependency(path)).map(|(path, _)| path.clone()).collect();
    let mut queue = vec![entrypoint.to_owned()];
    while let Some(path) = queue.pop() {
        let Some(scan) = by_path.get(path.as_str()) else { continue };
        if !reached.insert(path.clone()) {
            continue;
        }
        if scan.dynamic_import {
            return everything();
        }
        let directory = path.rsplit_once('/').map_or("", |(directory, _)| directory);
        for import in &scan.imports {
            if let Some(found) = resolve_import(directory, import, &by_path) {
                queue.push(found);
            }
        }
    }
    reached
}

/// `./x.mjs`, `./x` (with an extension added) or `./dir` (its index) next to the importing file.
fn resolve_import(directory: &str, import: &str, files: &BTreeMap<&str, &code::FileScan>) -> Option<String> {
    let mut parts: Vec<&str> = if directory.is_empty() { Vec::new() } else { directory.split('/').collect() };
    for part in import.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    let base = parts.join("/");
    let candidates = [
        base.clone(),
        format!("{base}.mjs"),
        format!("{base}.js"),
        format!("{base}.cjs"),
        format!("{base}/index.mjs"),
        format!("{base}/index.js"),
        format!("{base}/index.cjs"),
    ];
    candidates.into_iter().find(|candidate| files.contains_key(candidate.as_str()))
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
    dependencies: capability::DependencyCapabilities,
) -> Capabilities {
    let mut capabilities = Capabilities {
        observed: observed.iter().map(|kind| (*kind).to_owned()).collect(),
        domains,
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
    if !observed.contains("env.enum") {
        let undeclared: Vec<&String> = env_names.iter().filter(|name| !info.env.contains(*name)).collect();
        if !undeclared.is_empty() {
            let names: Vec<&str> = undeclared.iter().take(5).map(|name| name.as_str()).collect();
            findings.push(
                Finding::new(
                    "perm.undeclared_env",
                    Class::Info,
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
