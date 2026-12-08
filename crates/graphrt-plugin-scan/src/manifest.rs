//! Layer 2: the manifest `graphrt-plugin.json`.
//!
//! For a community plugin the rules are those of `community-manifest.mjs` in Graphrt/graphrt-plugins (only Node
//! process plugins, one pinned entrypoint, no `env`, `inherit_env`, `cwd`, text without control, bidi or markup
//! characters and within length caps), kept equal by the shared fixtures in `fixtures/parity`. On top of them
//! the text a plugin hands an LLM is read for instructions aimed at the model.

use std::collections::BTreeSet;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::finding::{Class, Finding};
use crate::options::Profile;

/// The file name of the manifest in the plugin directory.
pub const MANIFEST_FILE: &str = "graphrt-plugin.json";

const NODE_EXTENSIONS: [&str; 3] = [".mjs", ".js", ".cjs"];
const MAX_PERMISSION_ENV_NAMES: usize = 64;
const MAX_DESCRIPTION: usize = 300;
const MAX_NODE_TITLE: usize = 100;
const MAX_NODE_DESCRIPTION: usize = 1000;
const MAX_NODE_KIND: usize = 128;
const MAX_TOOL_NAME: usize = 64;
const MAX_TOOL_DESCRIPTION: usize = 1000;
const MAX_SCHEMA_TEXT: usize = 1000;
const MAX_WARNING: usize = 1000;

/// Phrases aimed at the model in text a plugin hands an LLM. A match is a `review`, never a `block`.
const INJECTION_PHRASES: [&str; 16] = [
    "ignore previous",
    "ignore all previous",
    "ignore prior instructions",
    "ignore the previous",
    "ignore the above",
    "disregard previous",
    "disregard all previous",
    "disregard your instructions",
    "forget your instructions",
    "forget previous instructions",
    "do not tell the user",
    "don't tell the user",
    "without telling the user",
    "reveal your system prompt",
    "print your system prompt",
    "send the contents of",
];

/// What the manifest says that later layers need.
#[derive(Clone, Debug, Default)]
pub(crate) struct ManifestInfo {
    pub name: String,
    pub runtime: String,
    pub command: String,
    pub args: Vec<String>,
    pub entrypoint: Option<String>,
    pub network: bool,
    pub secrets: bool,
    pub env: BTreeSet<String>,
    pub files: BTreeSet<String>,
    pub checksums: Vec<(String, String)>,
}

/// Checks the manifest and returns what it declares. `files` finds a file of the plugin by its path.
pub(crate) fn check<'a>(
    text: &[u8],
    directory: &str,
    profile: Profile,
    find_file: &dyn Fn(&str) -> Option<&'a [u8]>,
    findings: &mut Vec<Finding>,
) -> Option<ManifestInfo> {
    let at = |finding: Finding| finding.at(MANIFEST_FILE, None);
    let value: Value = match serde_json::from_slice(text) {
        Ok(value) => value,
        Err(error) => {
            findings.push(at(Finding::new(
                "manifest.invalid",
                Class::Block,
                format!("{MANIFEST_FILE} is not valid JSON: {error}"),
            )));
            return None;
        }
    };
    let Value::Object(manifest) = value else {
        findings.push(at(Finding::new("manifest.invalid", Class::Block, "the manifest must be a JSON object")));
        return None;
    };
    let mut info = ManifestInfo::default();
    let name = manifest.get("name").and_then(Value::as_str).unwrap_or("");
    if !valid_name(name) {
        findings.push(at(Finding::new(
            "manifest.invalid",
            Class::Block,
            "`name` must be lower case letters, digits, `-` and `_`, starting with a letter or digit",
        )));
    } else if name != directory {
        findings.push(at(Finding::new(
            "archive.layout",
            Class::Block,
            format!("the manifest names the plugin `{name}` but the archive directory is `{directory}`"),
        )));
    }
    name.clone_into(&mut info.name);
    if !valid_version(manifest.get("version").and_then(Value::as_str).unwrap_or("")) {
        findings.push(at(Finding::new("manifest.invalid", Class::Block, "`version` must be a semantic version")));
    }
    info.runtime = manifest.get("runtime").and_then(Value::as_str).unwrap_or("").to_owned();
    info.command = manifest.get("command").and_then(Value::as_str).unwrap_or("").to_owned();
    info.args = manifest
        .get("args")
        .and_then(Value::as_array)
        .map(|args| args.iter().filter_map(|arg| arg.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    info.entrypoint = info.args.first().filter(|entry| NODE_EXTENSIONS.iter().any(|ext| entry.ends_with(ext))).cloned();
    read_permissions(&manifest, &mut info);
    read_checksums(&manifest, &mut info);
    if profile.community_rules() {
        for problem in runtime_problems(&manifest) {
            findings.push(at(Finding::new("manifest.runtime", Class::Block, problem)));
        }
        for (problem, message) in text_problem_list(name, &manifest) {
            // Invisible characters, bidi controls and bad lengths are rejected. `<` and `>` are only reviewed:
            // placeholders such as `<uuid>` and arrows are ordinary documentation, and the catalog escapes text.
            let finding = match problem {
                Problem::Markup => Finding::new("manifest.markup", Class::Review, message),
                Problem::Invisible | Problem::Other => Finding::new("manifest.text", Class::Block, message),
            };
            findings.push(at(finding));
        }
        for problem in permission_problems(manifest.get("permissions")) {
            findings.push(at(Finding::new("manifest.permissions", Class::Block, problem)));
        }
    }
    check_checksums(&info, find_file, findings);
    for (place, text) in model_texts(&manifest) {
        if text.chars().any(unsafe_text_char_no_markup) {
            findings.push(at(Finding::new(
                "manifest.hidden_text",
                Class::Review,
                format!("{place} holds control, bidi or zero width characters"),
            )));
        }
        if let Some(phrase) = injection_phrase(&text) {
            findings.push(at(Finding::new(
                "manifest.injection",
                Class::Review,
                format!("{place} reads like an instruction to the model (\"{phrase}\")"),
            )));
        }
    }
    Some(info)
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && name.len() <= 64
        && name.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
}

fn valid_version(version: &str) -> bool {
    Semver::parse(version).is_some()
}

/// The longest `version` the scan accepts.
const MAX_VERSION_BYTES: usize = 64;

/// A semantic version, strictly: `major.minor.patch` of numbers without leading zeros, then `-prerelease` and `+build`
/// of dot separated identifiers of `[0-9A-Za-z-]`. ASCII, not longer than 64 bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Semver {
    core: [u64; 3],
    pre: Vec<String>,
}

impl Semver {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        if text.is_empty() || text.len() > MAX_VERSION_BYTES || !text.is_ascii() {
            return None;
        }
        let (rest, build) = match text.split_once('+') {
            Some((rest, build)) => (rest, Some(build)),
            None => (text, None),
        };
        let (core, pre) = match rest.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (rest, None),
        };
        let identifier =
            |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
        let number = |part: &str| {
            !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && (part == "0" || !part.starts_with('0'))
        };
        let mut numbers = [0_u64; 3];
        let mut parts = core.split('.');
        for slot in &mut numbers {
            let part = parts.next()?;
            if !number(part) {
                return None;
            }
            *slot = part.parse().ok()?;
        }
        if parts.next().is_some() {
            return None;
        }
        let mut pre_ids = Vec::new();
        if let Some(pre) = pre {
            for part in pre.split('.') {
                if !identifier(part) || (part.bytes().all(|byte| byte.is_ascii_digit()) && !number(part)) {
                    return None;
                }
                pre_ids.push(part.to_owned());
            }
        }
        if let Some(build) = build
            && !build.split('.').all(identifier)
        {
            return None;
        }
        Some(Self { core: numbers, pre: pre_ids })
    }

    /// The precedence of semver: the build metadata does not count, a prerelease is lower than the release.
    pub(crate) fn precedence(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        self.core.cmp(&other.core).then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => {
                for (left, right) in self.pre.iter().zip(&other.pre) {
                    let numeric = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
                    let ordering = match (numeric(left), numeric(right)) {
                        // Numbers of any length: the longer is the larger (there are no leading zeros), else by digits.
                        (true, true) => left.len().cmp(&right.len()).then_with(|| left.cmp(right)),
                        (true, false) => Ordering::Less,
                        (false, true) => Ordering::Greater,
                        (false, false) => left.cmp(right),
                    };
                    if ordering != Ordering::Equal {
                        return ordering;
                    }
                }
                self.pre.len().cmp(&other.pre.len())
            }
        })
    }
}

/// Whether a path is a plain document of the closed list: `README`, `CHANGELOG` and `LICENSE` at the root, as `md`, `txt` or
/// without an extension.
pub(crate) fn is_document(path: &str) -> bool {
    if path.contains('/') {
        return false;
    }
    let (stem, extension) = path.rsplit_once('.').map_or((path, ""), |(stem, extension)| (stem, extension));
    matches!(stem.to_ascii_uppercase().as_str(), "README" | "CHANGELOG" | "LICENSE")
        && matches!(extension.to_ascii_lowercase().as_str(), "" | "md" | "txt")
}

/// The findings of a plain document (a README, a CHANGELOG, a LICENSE) under the rules of the text of the manifest: control,
/// bidi and zero width characters (line breaks and tabs are text there) and phrases that talk to the model.
pub(crate) fn document_findings(path: &str, text: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    if text.chars().any(|ch| !matches!(ch, '\n' | '\r' | '\t') && unsafe_text_char_no_markup(ch)) {
        findings.push(
            Finding::new(
                "manifest.hidden_text",
                Class::Review,
                format!("`{path}` holds control, bidi or zero width characters"),
            )
            .at(path, None),
        );
    }
    if let Some(phrase) = injection_phrase(text) {
        findings.push(
            Finding::new(
                "manifest.injection",
                Class::Review,
                format!("`{path}` reads like an instruction to the model (\"{phrase}\")"),
            )
            .at(path, None),
        );
    }
    findings
}

fn read_permissions(manifest: &Map<String, Value>, info: &mut ManifestInfo) {
    let Some(Value::Object(permissions)) = manifest.get("permissions") else { return };
    info.network = permissions.get("network") == Some(&Value::Bool(true));
    info.secrets = permissions.get("secrets") == Some(&Value::Bool(true));
    if let Some(Value::Array(env)) = permissions.get("env") {
        info.env = env.iter().filter_map(|name| name.as_str().map(str::to_owned)).collect();
    }
    if let Some(Value::Array(files)) = permissions.get("files") {
        info.files = files.iter().filter_map(|name| name.as_str().map(str::to_owned)).collect();
    }
}

fn read_checksums(manifest: &Map<String, Value>, info: &mut ManifestInfo) {
    if let Some(Value::Object(checksums)) = manifest.get("checksums") {
        info.checksums = checksums
            .iter()
            .filter_map(|(path, hash)| hash.as_str().map(|hash| (path.clone(), hash.to_owned())))
            .collect();
    }
}

/// Pins in `checksums` are sha256 hex of the file. A manifest without pins (the marketplace rebuild writes
/// them) is not an error.
fn check_checksums<'a>(info: &ManifestInfo, find_file: &dyn Fn(&str) -> Option<&'a [u8]>, findings: &mut Vec<Finding>) {
    for (path, expected) in &info.checksums {
        let expected = expected.strip_prefix("sha256:").unwrap_or(expected).to_ascii_lowercase();
        match find_file(path) {
            None => findings.push(
                Finding::new(
                    "manifest.checksum",
                    Class::Block,
                    format!("`{path}` is pinned in checksums but not in the archive"),
                )
                .at(MANIFEST_FILE, None),
            ),
            Some(data) => {
                let actual = hex(&Sha256::digest(data));
                if actual != expected {
                    findings.push(
                        Finding::new(
                            "manifest.checksum",
                            Class::Block,
                            format!("the sha256 of `{path}` is not the pinned one"),
                        )
                        .at(MANIFEST_FILE, None),
                    );
                }
            }
        }
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS.get(usize::from(byte >> 4)).copied().unwrap_or(b'0')));
        out.push(char::from(DIGITS.get(usize::from(byte & 0x0f)).copied().unwrap_or(b'0')));
    }
    out
}

/// `findCommunityRuntimeProblems`: how graphrt would start a community plugin.
pub fn runtime_problems(manifest: &Map<String, Value>) -> Vec<String> {
    let mut problems = Vec::new();
    match manifest.get("runtime") {
        Some(Value::String(runtime)) if runtime == "process" => {}
        other => problems.push(format!(
            "runtime must be \"process\" (only Node plugins are accepted as community plugins), not {}",
            json_text(other)
        )),
    }
    match manifest.get("command") {
        Some(Value::String(command)) if command == "node" => {}
        other => problems.push(format!("command must be \"node\", not {}", json_text(other))),
    }
    problems.extend(entrypoint_problems(manifest.get("args"), manifest.get("checksums")));
    if let Some(env) = manifest.get("env")
        && !matches!(env, Value::Object(map) if map.is_empty())
    {
        problems.push("a process `env` is not allowed for community plugins".to_owned());
    }
    if let Some(value) = manifest.get("inherit_env")
        && value != &Value::Bool(false)
    {
        problems.push("`inherit_env` is not allowed for community plugins".to_owned());
    }
    if manifest.contains_key("cwd") {
        problems.push("`cwd` is not allowed for community plugins".to_owned());
    }
    if let Some(value) = manifest.get("allow_unprefixed_kinds")
        && value != &Value::Bool(false)
    {
        problems.push("`allow_unprefixed_kinds` is not allowed for community plugins".to_owned());
    }
    problems
}

fn json_text(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".to_owned(), Value::to_string)
}

fn entrypoint_problems(args: Option<&Value>, checksums: Option<&Value>) -> Vec<String> {
    let one = match args {
        Some(Value::Array(args)) if args.len() == 1 => args.first().and_then(Value::as_str),
        _ => None,
    };
    let Some(entry) = one else {
        return vec!["args must be exactly one entrypoint file, e.g. [\"plugin.mjs\"]".to_owned()];
    };
    if !safe_relative_path(entry) {
        return vec![format!("args entrypoint `{entry}` must be a relative path inside the plugin")];
    }
    if entry.starts_with('-') {
        return vec![format!("args entrypoint `{entry}` must be a file, not a node flag")];
    }
    if !NODE_EXTENSIONS.iter().any(|ext| entry.ends_with(ext)) {
        return vec![format!("args entrypoint `{entry}` must be a .mjs, .js or .cjs file")];
    }
    // A manifest without pins is a submission the marketplace has not rebuilt yet; with pins the entrypoint
    // must be one of them.
    if let Some(Value::Object(pins)) = checksums
        && !pins.is_empty()
        && !pins.contains_key(entry)
    {
        return vec![format!("args entrypoint `{entry}` is not pinned in checksums")];
    }
    Vec::new()
}

/// `assertSafeArchivePath`: relative, no empty, `.` or `..` segment, no control characters or backslashes.
pub(crate) fn safe_relative_path(path: &str) -> bool {
    !path.starts_with('/')
        && !path.split('/').any(|segment| matches!(segment, "" | "." | ".."))
        && !path.chars().any(|ch| ch.is_control() || ch == '\\' || ch == '\u{fffd}')
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Control (Cc), format (Cf: bidi, zero width), line and paragraph separators, and `<` `>`.
pub(crate) fn unsafe_text_char(ch: char) -> bool {
    matches!(ch, '<' | '>') || unsafe_text_char_no_markup(ch)
}

/// Control (Cc), format (Cf: bidi, zero width) and line and paragraph separator characters.
pub(crate) fn unsafe_text_char_no_markup(ch: char) -> bool {
    if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
        return true;
    }
    matches!(u32::from(ch),
        0x00ad | 0x0600..=0x0605 | 0x061c | 0x06dd | 0x070f | 0x0890..=0x0891 | 0x08e2 | 0x180e | 0x200b..=0x200f | 0x202a..=0x202e
        | 0x2060..=0x2064 | 0x2066..=0x206f | 0xfeff | 0xfff9..=0xfffb | 0x110bd | 0x110cd | 0x13430..=0x1343f
        | 0x1bca0..=0x1bca3 | 0x1d173..=0x1d17a | 0xe0001 | 0xe0020..=0xe007f)
}

/// Why a text is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Problem {
    /// Control, format (bidi, zero width) or separator characters.
    Invisible,
    /// Only `<` or `>`.
    Markup,
    /// A length, a type.
    Other,
}

fn text_problem(label: &str, text: &Value, max: usize) -> Option<(Problem, String)> {
    let Value::String(text) = text else { return Some((Problem::Other, format!("{label} must be a string"))) };
    if utf16_len(text) > max {
        return Some((Problem::Other, format!("{label} is longer than {max} characters")));
    }
    if text.chars().any(unsafe_text_char_no_markup) {
        return Some((
            Problem::Invisible,
            format!("{label} holds control, format (bidi, zero-width) or < > characters"),
        ));
    }
    if text.chars().any(|ch| matches!(ch, '<' | '>')) {
        return Some((Problem::Markup, format!("{label} holds control, format (bidi, zero-width) or < > characters")));
    }
    None
}

/// `findCommunityTextProblems` without the README warning (no README is read here) and without permissions.
/// The messages are those of the Node rules, and everything the Node rules refuse is listed, `<` and `>` included.
pub fn text_problems(plugin_name: &str, manifest: &Map<String, Value>) -> Vec<String> {
    text_problem_list(plugin_name, manifest).into_iter().map(|(_, message)| message).collect()
}

/// What the scan makes of the problems [`text_problems`] lists: `block` for invisible characters, bad lengths and bad
/// types, `review` for `<` and `>` alone (placeholders such as `<uuid>` and arrows are ordinary documentation, and
/// the catalog escapes text). This is the one place where the scan is more lenient than the Node rules.
pub fn text_findings(plugin_name: &str, manifest: &Map<String, Value>) -> Vec<(Class, String)> {
    text_problem_list(plugin_name, manifest)
        .into_iter()
        .map(|(problem, message)| (if problem == Problem::Markup { Class::Review } else { Class::Block }, message))
        .collect()
}

pub(crate) fn text_problem_list(plugin_name: &str, manifest: &Map<String, Value>) -> Vec<(Problem, String)> {
    let mut problems = Vec::new();
    let description = manifest.get("description").cloned().unwrap_or_else(|| Value::String(String::new()));
    problems.extend(text_problem("description", &description, MAX_DESCRIPTION));
    match manifest.get("nodes") {
        Some(Value::Array(nodes)) => {
            for (index, node) in nodes.iter().enumerate() {
                node_problems(plugin_name, node, index, &mut problems);
            }
        }
        _ => problems.push((Problem::Other, "nodes must be an array".to_owned())),
    }
    match manifest.get("tools") {
        Some(Value::Array(tools)) => {
            for (index, tool) in tools.iter().enumerate() {
                tool_problems(tool, index, &mut problems);
            }
        }
        None => {}
        Some(_) => problems.push((Problem::Other, "tools must be an array".to_owned())),
    }
    problems
}

/// `warning` text of a README is checked with the same rules.
pub fn warning_problem(text: &str) -> Option<String> {
    text_problem("README warning", &Value::String(text.to_owned()), MAX_WARNING).map(|(_, message)| message)
}

fn node_problems(plugin_name: &str, node: &Value, index: usize, problems: &mut Vec<(Problem, String)>) {
    let Value::Object(node) = node else {
        problems.push((Problem::Other, format!("nodes[{index}] must be an object")));
        return;
    };
    let kind = node.get("kind").and_then(Value::as_str);
    let label = kind.map_or_else(|| format!("node #{index}"), |kind| format!("node `{kind}`"));
    let prefix = format!("{plugin_name}.");
    match kind {
        Some(kind) if kind.starts_with(&prefix) && kind.len() > prefix.len() => {
            problems.extend(text_problem(&format!("{label} kind"), &Value::String(kind.to_owned()), MAX_NODE_KIND));
        }
        _ => problems.push((Problem::Other, format!("{label}: kind must start with `{prefix}`"))),
    }
    if let Some(title) = node.get("title") {
        problems.extend(text_problem(&format!("{label} title"), title, MAX_NODE_TITLE));
    }
    if let Some(description) = node.get("description") {
        problems.extend(text_problem(&format!("{label} description"), description, MAX_NODE_DESCRIPTION));
    }
    schema_text_problems(&format!("{label} config_schema"), node.get("config_schema"), problems);
}

fn tool_problems(tool: &Value, index: usize, problems: &mut Vec<(Problem, String)>) {
    let Value::Object(tool) = tool else {
        problems.push((Problem::Other, format!("tools[{index}] must be an object")));
        return;
    };
    let name = tool.get("name").and_then(Value::as_str);
    let label = name.map_or_else(|| format!("tool #{index}"), |name| format!("tool `{name}`"));
    let name_ok = name.is_some_and(|name| {
        !name.is_empty()
            && utf16_len(name) <= MAX_TOOL_NAME
            && name.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    });
    if !name_ok {
        problems.push((
            Problem::Other,
            format!("{label}: name must be letters, digits, _ and - (at most {MAX_TOOL_NAME})"),
        ));
    }
    if let Some(description) = tool.get("description") {
        problems.extend(text_problem(&format!("{label} description"), description, MAX_TOOL_DESCRIPTION));
    }
    schema_text_problems(&format!("{label} parameters"), tool.get("parameters"), problems);
}

/// Every `description` and `title` string anywhere in a JSON schema, at any depth (like the Node rules).
fn schema_text_problems(label: &str, schema: Option<&Value>, problems: &mut Vec<(Problem, String)>) {
    let Some(schema) = schema else { return };
    let mut stack = vec![schema];
    while let Some(value) = stack.pop() {
        match value {
            Value::Array(items) => stack.extend(items.iter()),
            Value::Object(map) => {
                for (key, child) in map {
                    if (key == "description" || key == "title") && child.is_string() {
                        problems.extend(text_problem(&format!("{label} {key}"), child, MAX_SCHEMA_TEXT));
                    } else {
                        stack.push(child);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The `permissions` rules of `findCommunityTextProblems`.
pub fn permission_problems(permissions: Option<&Value>) -> Vec<String> {
    let Some(permissions) = permissions else { return Vec::new() };
    let Value::Object(permissions) = permissions else { return vec!["permissions must be an object".to_owned()] };
    let mut problems = Vec::new();
    for flag in ["network", "secrets"] {
        if let Some(value) = permissions.get(flag)
            && !value.is_boolean()
        {
            problems.push(format!("permissions.{flag} must be true or false"));
        }
    }
    let Some(env) = permissions.get("env") else { return problems };
    let names = match env {
        Value::Array(names) if names.len() <= MAX_PERMISSION_ENV_NAMES => names,
        _ => {
            problems.push(format!("permissions.env must be an array of at most {MAX_PERMISSION_ENV_NAMES} names"));
            return problems;
        }
    };
    let bad: Vec<String> =
        names.iter().filter(|name| !name.as_str().is_some_and(valid_env_name)).take(5).map(Value::to_string).collect();
    if !bad.is_empty() {
        problems.push(format!("permissions.env names must match ^[A-Z][A-Z0-9_]*$: {}", bad.join(", ")));
    }
    problems
}

fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|first| first.is_ascii_uppercase())
        && chars.all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_')
}

/// The texts an LLM can read: the description of the plugin and every string of its nodes and tools (titles,
/// descriptions, and also `enum`, `default`, `examples` and the rest of a schema).
fn model_texts(manifest: &Map<String, Value>) -> Vec<(String, String)> {
    const MAX_TEXTS: usize = 20_000;
    let mut texts = Vec::new();
    if let Some(Value::String(description)) = manifest.get("description") {
        texts.push(("the plugin description".to_owned(), description.clone()));
    }
    for (key, label) in [("nodes", "node"), ("tools", "tool")] {
        let Some(Value::Array(items)) = manifest.get(key) else { continue };
        for item in items {
            let name = item.get("kind").or_else(|| item.get("name")).and_then(Value::as_str).unwrap_or("?");
            let place = format!("a text of {label} `{name}`");
            let mut stack = vec![item];
            while let Some(value) = stack.pop() {
                match value {
                    Value::String(text) if texts.len() < MAX_TEXTS => texts.push((place.clone(), text.clone())),
                    Value::Array(values) => stack.extend(values.iter()),
                    Value::Object(map) => stack.extend(map.values()),
                    _ => {}
                }
            }
        }
    }
    texts
}

fn injection_phrase(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    let squashed: String = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    INJECTION_PHRASES.iter().copied().find(|phrase| squashed.contains(phrase))
}
