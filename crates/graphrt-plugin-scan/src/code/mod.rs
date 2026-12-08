//! Layer 6: patterns in JavaScript source, read from a real syntax tree (oxc), not from text.
//!
//! The principle of the design: a pattern that has almost no honest use in a plugin (download then run,
//! a native addon, `eval` of network or encoded data, a hidden way to reach `child_process`) is `block`. A
//! pattern with honest uses (spawning `ffmpeg`, naming a host) is not a finding but a recorded capability, and
//! only a growth of the capabilities calls a human (see `capability.rs`).
//!
//! The rules fail closed. Whatever the scan cannot be sure of is a `review` finding and is never clean: a file
//! that does not parse, `require(x)` and `import(x)` with a name that is not a constant, `eval` and `Function`
//! reached any way but a direct call with a literal (`(0, eval)(x)`, `globalThis.eval(x)`, `const e = eval`,
//! `f.constructor(x)`), `require` used as a value, the global object used as a value, a loader that is not
//! known. Strings are folded first, so `['child', 'process'].join('_')` is read as `child_process`.

mod access;
mod calls;
mod collect;
mod finish;
mod helpers;
mod judge;
mod lists;
mod record;
mod spawn;
#[cfg(test)]
mod tests;
mod text;
mod visit;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use oxc_allocator::Allocator;
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_span::SourceType;

use crate::finding::{Class, Finding};

use collect::{Binding, Collector};

const MAX_PER_CODE_AND_FILE: usize = 5;

/// The parser recurses on nesting. This much stack per byte of source is more than the deepest construct needs
/// (measured, debug build, about 2 KiB per level and a level is at least one byte).
const STACK_PER_BYTE: usize = 4096;

const MIN_STACK: usize = 64 * 1024 * 1024;

const MAX_NESTED_DEPTH: u8 = 3;

/// The work one scan may do in all its files together. The parser is linear, but the rules look at some
/// subtrees more than once, and a hostile archive is built to make that expensive. Past the budget the file being
/// read is left (it is reported, `incomplete`, never clean) and so is every file after it.
#[derive(Debug)]
pub(crate) struct Budget {
    nodes: AtomicU64,
    max_nodes: u64,
    deadline: Instant,
    spent: AtomicBool,
    /// Entries taken so far into each set the report keeps, and how many each may hold (see `SetKind`).
    entries: [AtomicU64; 4],
    max_entries: [u64; 4],
}

/// The sets a scan collects from the code, each bounded for the whole scan: a hostile archive can hold millions of
/// distinct host names, and the sets are held in memory and written to the report.
#[derive(Clone, Copy)]
pub(crate) enum SetKind {
    Domains = 0,
    Env = 1,
    Commands = 2,
    Mentions = 3,
}

impl SetKind {
    fn what(self) -> &'static str {
        match self {
            Self::Domains => "host names",
            Self::Env => "environment variable names",
            Self::Commands => "program names",
            Self::Mentions => "strings that can name a file",
        }
    }
}

impl Budget {
    pub(crate) fn new(max_nodes: u64, max_millis: u64) -> Self {
        Self {
            nodes: AtomicU64::new(0),
            max_nodes,
            deadline: Instant::now() + Duration::from_millis(max_millis),
            spent: AtomicBool::new(false),
            entries: [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)],
            max_entries: [10_000, 2_000, 500, 500_000],
        }
    }

    /// How many distinct domains, environment names, programs and strings each scan may hold in all.
    pub(crate) fn with_set_limits(mut self, domains: u64, env: u64, commands: u64, mentions: u64) -> Self {
        self.max_entries = [domains, env, commands, mentions];
        self
    }

    /// Takes room for one more entry of a set. `false` when the set is full.
    fn take(&self, kind: SetKind) -> bool {
        let index = kind as usize;
        let (Some(entries), Some(max)) = (self.entries.get(index), self.max_entries.get(index)) else {
            return false;
        };
        entries.fetch_add(1, Ordering::Relaxed) < *max
    }

    /// Takes `nodes` of the budget. `false` when it is spent (nodes, or time).
    fn charge(&self, nodes: u64) -> bool {
        if self.spent.load(Ordering::Relaxed) {
            return false;
        }
        let used = self.nodes.fetch_add(nodes, Ordering::Relaxed) + nodes;
        if used > self.max_nodes || Instant::now() > self.deadline {
            self.spent.store(true, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub(crate) fn is_spent(&self) -> bool {
        self.spent.load(Ordering::Relaxed)
    }
}

/// What one source file does.
#[derive(Debug, Default)]
pub(crate) struct FileScan {
    /// Capability kinds seen (`net.http`, ...).
    pub observed: BTreeSet<&'static str>,
    /// Registered domains (and IP addresses) named by URLs.
    pub domains: BTreeSet<String>,
    /// `process.env.NAME` names read.
    pub env_names: BTreeSet<String>,
    /// The file uses the secrets of the request context.
    pub uses_secrets: bool,
    /// The file handles file values (`$file`, `$file_out`, `fileOut`).
    pub uses_files: bool,
    /// The file writes a file at a path outside the plugin's own directories.
    pub writes_outside: bool,
    /// The file could not be read to its end.
    pub incomplete: bool,
    /// Findings, located in the file.
    pub findings: Vec<Finding>,
    /// Short string constants of the file: how other files and archive entries are named.
    pub mentions: BTreeSet<String>,
    /// The file loads a module by a name that is not a constant.
    pub dynamic_import: bool,
    /// Relative module names the file loads (`require('./x')`, `import './x.mjs'`): what they name is code, whatever
    /// the extension.
    pub import_targets: Vec<String>,
    /// The file can run code that is not in the file: a computed `require`, `eval` by any route, a worker, a
    /// computed command. If a file that runs with the plugin can, no file of the archive is known to be dead.
    pub can_load_code: bool,
    /// Programs the file starts by name (`ffmpeg`, `git`), `*` when the name is not a literal.
    pub commands: BTreeSet<String>,
}

/// Scans one JavaScript file. `path` is the path inside the plugin directory.
pub(crate) fn scan_file(path: &str, data: &[u8], max_bytes: u64, budget: &Arc<Budget>) -> FileScan {
    if budget.is_spent() {
        return failed(path, "scan.budget", "was not read: the scan used up its work budget".to_owned());
    }
    if data.len() as u64 > max_bytes {
        return failed(
            path,
            "code.too_large",
            format!("is {} bytes, more than the {max_bytes} the code rules read, so it was not analysed", data.len()),
        );
    }
    let text = String::from_utf8_lossy(data);
    let stack = MIN_STACK.max(data.len().saturating_mul(STACK_PER_BYTE));
    let outcome = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(stack)
            .spawn_scoped(scope, || analyse(path, &text, 0, SourceKind::of(path), budget))
            .map(std::thread::ScopedJoinHandle::join)
    });
    match outcome {
        Ok(Ok(scan)) => scan,
        Ok(Err(_)) => failed(path, "code.unparsed", "made the parser fail, so what it does is not known".to_owned()),
        Err(_) => failed(path, "code.too_large", "could not be read: no thread for the parser".to_owned()),
    }
}

fn failed(path: &str, code: &'static str, what: String) -> FileScan {
    let mut scan = FileScan { incomplete: true, ..FileScan::default() };
    scan.findings.push(Finding::new(code, Class::Review, format!("`{path}` {what}")).at(path, None));
    scan
}

#[derive(Clone, Copy)]
enum SourceKind {
    Module,
    Script,
    Other(SourceTypeChoice),
}

#[derive(Clone, Copy)]
enum SourceTypeChoice {
    Unambiguous,
    FromPath,
}

impl SourceKind {
    fn of(path: &str) -> Self {
        match crate::files::extension(path).as_str() {
            "mjs" => Self::Module,
            "cjs" => Self::Script,
            "ts" | "mts" | "cts" | "tsx" | "jsx" => Self::Other(SourceTypeChoice::FromPath),
            _ => Self::Other(SourceTypeChoice::Unambiguous),
        }
    }
}

/// Parses and analyses `source`. `nested` counts the `data:` modules that led here.
///
/// A file Node loads as CommonJS may use what a module may not (`return` at the top, `<!--` comments, `with`), so a
/// `.js` or other file is tried as a script first and as a module second. A file that parses as neither is
/// reported and the file is not fully known.
fn analyse(path: &str, source: &str, nested: u8, kind: SourceKind, budget: &Arc<Budget>) -> FileScan {
    let allocator = Allocator::default();
    let types: Vec<SourceType> = match kind {
        SourceKind::Module => vec![SourceType::mjs()],
        SourceKind::Script => vec![SourceType::cjs()],
        SourceKind::Other(SourceTypeChoice::FromPath) => {
            vec![SourceType::from_path(path).unwrap_or_else(|_| SourceType::unambiguous())]
        }
        SourceKind::Other(SourceTypeChoice::Unambiguous) => vec![SourceType::cjs(), SourceType::unambiguous()],
    };
    let mut parsed = Vec::new();
    for source_type in types {
        let attempt = Parser::new(&allocator, source, source_type).parse();
        let clean = !attempt.panicked && attempt.errors.is_empty();
        parsed.push(attempt);
        if clean {
            break;
        }
    }
    let chosen = parsed.iter().position(|attempt| !attempt.panicked && attempt.errors.is_empty()).unwrap_or(0);
    let Some(attempt) = parsed.get(chosen) else {
        return failed(path, "code.unparsed", "could not be parsed".to_owned());
    };
    let mut rules = Rules::new(path, source, nested, budget);
    if attempt.panicked || !attempt.errors.is_empty() {
        let why = attempt.errors.first().map_or_else(String::new, |error| format!(": {}", error.message));
        rules.out.incomplete = true;
        rules.push(
            "code.unparsed",
            Class::Review,
            None,
            format!("does not parse as JavaScript{why}, so what it does is not fully known"),
        );
    }
    rules.strict = attempt.program.source_type.is_module()
        || attempt.program.directives.iter().any(|directive| directive.directive == "use strict");
    let mut collector = Collector::default();
    collector.visit_program(&attempt.program);
    rules.locals = collector.names;
    rules.declared = collector.declared;
    rules.process_aliases = collector.process_aliases;
    rules.bindings = collector.bindings;
    rules.visit_program(&attempt.program);
    rules.finish();
    rules.out
}

#[derive(Default)]
struct Flags {
    net: bool,
    eval_nonliteral: bool,
    eval_line: u32,
    write: bool,
    chmod: bool,
    spawn: bool,
    decoder: bool,
    char_codes: bool,
    console: bool,
}

struct SpawnCall {
    name: String,
    line: u32,
    shell_from_input: bool,
    /// The literal command downloads something and runs it (`curl ... | sh`).
    download_and_run: bool,
    /// Why the call starts something that is not a named program: an interpreter, a flag that takes code, a
    /// command that is not a literal.
    risky: Option<&'static str>,
    /// The programs a literal command starts (`*` when the name is not a literal).
    programs: Vec<String>,
    /// The code or command it runs is not in the file (so with the network it is download and execute).
    code_not_literal: bool,
}

struct FsCall {
    name: String,
    line: u32,
    first_literal: Option<String>,
    /// The string constants that build the path (or the paths) a write is given: `process.env.HOME + '/.bashrc'`.
    fragments: Vec<String>,
}

struct Rules {
    path: String,
    line_starts: Vec<usize>,
    out: FileScan,
    counts: Vec<(&'static str, usize)>,
    modules: BTreeSet<String>,
    spawn_calls: Vec<SpawnCall>,
    fs_calls: Vec<FsCall>,
    sensitive_line: Option<u32>,
    hex_idents: usize,
    env_enumerating: u32,
    flags: Flags,
    nested: u8,
    /// Objects the file built itself (see `Locals`).
    locals: HashSet<String>,
    /// Strict mode: `this` in a plain function is not the global object.
    strict: bool,
    /// Names that look like hosts, in this file. Counted as domains when the file uses the network.
    host_candidates: Vec<String>,
    ip_candidates: Vec<(String, u32)>,
    net_events: Vec<NetEvent>,
    /// What the names bound by importing a sensitive module stand for (see `SENSITIVE_MODULES`).
    bindings: HashMap<String, Binding>,
    /// Identifiers and members that are the callee of a call the rules judge: the one way to use a sensitive
    /// binding that is not `review`.
    direct_idents: HashSet<u32>,
    direct_members: HashSet<(u32, u32)>,
    budget: Arc<Budget>,
    visited: u64,
    stopped: bool,
    /// A set the report keeps was full, so this file has names that were left out.
    full: Vec<SetKind>,
    /// Loads of a module that is not safe (`require`, `import()`, `getBuiltinModule`) in the one position that is
    /// judged: bound to a name by a declaration, or the object of a member that is called. By start of the load.
    judged_loads: HashSet<u32>,
    /// Lines of what starts a server, or is a server (`createServer`, `listen`, `new Server`).
    server_events: Vec<u32>,
    /// Names the file declares, and names it binds to the module `process`.
    declared: HashSet<String>,
    process_aliases: HashSet<String>,
    /// How many plain functions the visitor is in (an arrow function uses the `arguments` of the one around it).
    function_depth: u32,
    /// The visitor is in an import declaration (its names are not declarations of the kind `code.shadow` is about).
    in_import: bool,
}

/// A call that talks to the network: whether its destination is written in the code.
struct NetEvent {
    line: u32,
    known: bool,
    /// The name is only a network call when a module that talks to the network is imported.
    needs_module: bool,
}

impl FileScan {
    fn observed_net(&self) -> bool {
        self.observed.contains("net.http") || self.observed.contains("net.raw")
    }
}
