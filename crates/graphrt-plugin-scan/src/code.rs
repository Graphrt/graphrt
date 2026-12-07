//! Layer 6: static patterns in JavaScript source (design phase 1: lexical, see `lexer.rs`).
//!
//! The principle of the design: a pattern that has almost no honest use in a plugin (download then run,
//! a native addon, `eval` of network or encoded data, a hidden way to reach `child_process`) is `block`. A
//! pattern with honest uses (spawning `ffmpeg`, naming a host) is not a finding but a recorded capability, and
//! only a growth of the capabilities calls a human (see `capability.rs`). What cannot be followed (`require(x)`,
//! `globalThis[x]`) is recorded as `dynamic.*` and is `review`.

use std::collections::BTreeSet;

use crate::capability::registered_domain;
use crate::finding::{Class, Finding};
use crate::lexer::{Tok, Token, lex};

const MAX_PER_CODE_AND_FILE: usize = 5;
const NODE_NET_RAW: [&str; 8] = ["net", "tls", "dgram", "dns", "dns/promises", "http2", "ws", "websocket"];
const NODE_NET_HTTP: [&str; 11] =
    ["http", "https", "undici", "node-fetch", "axios", "got", "superagent", "request", "needle", "ky", "cross-fetch"];
const SPAWN_MODULES: [&str; 3] = ["child_process", "worker_threads", "cluster"];
const SPAWN_CALLS: [&str; 7] = ["exec", "execSync", "execFile", "execFileSync", "spawn", "spawnSync", "fork"];
const FS_READS: [&str; 7] =
    ["readFile", "readFileSync", "createReadStream", "readdir", "readdirSync", "opendir", "readlink"];
const FS_WRITES: [&str; 14] = [
    "writeFile",
    "writeFileSync",
    "appendFile",
    "appendFileSync",
    "createWriteStream",
    "mkdir",
    "mkdirSync",
    "rm",
    "rmSync",
    "unlink",
    "unlinkSync",
    "rename",
    "copyFile",
    "symlink",
];
const FS_CHMOD: [&str; 4] = ["chmod", "chmodSync", "fchmod", "lchmod"];
const VM_RUN: [&str; 4] = ["runInContext", "runInNewContext", "runInThisContext", "compileFunction"];
const HIDDEN_EXEC_STRINGS: [&str; 9] =
    ["eval", "ev", "child_process", "child", "process", "spawn", "exec", "Function", "constructor"];
const OUTSIDE_ROOTS: [&str; 8] = ["/etc/", "/proc/", "/sys/", "/root/", "/home/", "/Users/", "/var/", "/usr/"];
/// Path segments that name credentials or a browser profile wherever they are.
const SENSITIVE_SEGMENTS: [&str; 8] =
    [".ssh", ".aws", ".gnupg", ".kube", "Keychains", ".mozilla", "google-chrome", "BraveSoftware"];
/// Names of files that are credentials only inside a path (`Cookies` alone is a header, `id_rsa` a test name).
const SENSITIVE_IN_PATH: [&str; 9] = [
    "Login Data",
    "Cookies",
    "Local State",
    "Web Data",
    "id_rsa",
    "id_ed25519",
    "logins.json",
    "key4.db",
    "cookies.sqlite",
];
const IGNORED_HOSTS: [&str; 10] = [
    "localhost",
    "example.com",
    "example.org",
    "example.net",
    "w3.org",
    "json-schema.org",
    "schemas.openxmlformats.org",
    "schema.org",
    "xmlns.com",
    "purl.org",
];

/// What one source file does.
#[derive(Debug, Default)]
pub(crate) struct FileScan {
    /// Capability kinds seen (`net.http`, ...).
    pub observed: BTreeSet<&'static str>,
    /// Registered domains named by URLs.
    pub domains: BTreeSet<String>,
    /// `process.env.NAME` names read.
    pub env_names: BTreeSet<String>,
    /// The file uses the secrets of the request context.
    pub uses_secrets: bool,
    /// The file handles file values (`$file`, `$file_out`, `fileOut`).
    pub uses_files: bool,
    /// The file writes a file at a path outside the plugin's own directories.
    pub writes_outside: bool,
    /// The lexer could not follow the file to its end.
    pub incomplete: bool,
    /// Relative module specifiers (`./x.mjs`, `../lib/y`) the file imports.
    pub imports: Vec<String>,
    /// The file loads a module by a name that is not a literal, so it may load any file.
    pub dynamic_import: bool,
    /// Findings, located in the file.
    pub findings: Vec<Finding>,
}

struct Ctx<'a> {
    path: &'a str,
    tokens: Vec<Token>,
    out: FileScan,
    counts: Vec<(&'static str, usize)>,
    modules: BTreeSet<String>,
    sensitive_line: Option<u32>,
    outside_line: Option<u32>,
    hex_idents: usize,
    flags: Flags,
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
    console: bool,
    shift_rotator: bool,
}

/// Scans one JavaScript file. `path` is the path inside the plugin directory.
pub(crate) fn scan_file(path: &str, data: &[u8]) -> FileScan {
    let lexed = lex(data);
    let mut ctx = Ctx {
        path,
        tokens: lexed.tokens,
        out: FileScan { incomplete: lexed.incomplete, ..FileScan::default() },
        counts: Vec::new(),
        modules: BTreeSet::new(),
        sensitive_line: None,
        outside_line: None,
        hex_idents: 0,
        flags: Flags::default(),
    };
    if lexed.incomplete {
        ctx.push("code.unparsed", Class::Review, None, "the file could not be read to its end (an unterminated string, comment or template), so what it does is not fully known".to_owned());
    }
    ctx.collect_modules();
    ctx.walk();
    ctx.finish();
    ctx.out
}

impl Ctx<'_> {
    fn push(&mut self, code: &'static str, class: Class, line: Option<u32>, message: String) {
        match self.counts.iter_mut().find(|entry| entry.0 == code) {
            Some(entry) if entry.1 >= MAX_PER_CODE_AND_FILE => return,
            Some(entry) => entry.1 += 1,
            None => self.counts.push((code, 1)),
        }
        self.out.findings.push(Finding::new(code, class, message).at(self.path, line));
    }

    fn tok(&self, index: usize) -> Option<&Tok> {
        self.tokens.get(index).map(|token| &token.tok)
    }

    fn line(&self, index: usize) -> Option<u32> {
        self.tokens.get(index).map(|token| token.line)
    }

    fn ident(&self, index: usize) -> Option<&str> {
        match self.tok(index) {
            Some(Tok::Ident(word)) => Some(word.as_str()),
            _ => None,
        }
    }

    fn is_ident(&self, index: usize, word: &str) -> bool {
        self.ident(index) == Some(word)
    }

    fn is_punct(&self, index: usize, ch: char) -> bool {
        self.tok(index) == Some(&Tok::Punct(ch))
    }

    fn string(&self, index: usize) -> Option<&str> {
        match self.tok(index) {
            Some(Tok::Str(text)) => Some(text.as_str()),
            _ => None,
        }
    }

    fn prev_is_dot(&self, index: usize) -> bool {
        index > 0 && self.is_punct(index - 1, '.')
    }

    /// The index after the `)` that closes the `(` at `open`, looking at most `max` tokens ahead.
    fn close_paren(&self, open: usize, max: usize) -> usize {
        let mut depth = 0_usize;
        for offset in 0..max {
            let index = open + offset;
            match self.tok(index) {
                Some(Tok::Punct('(')) => depth += 1,
                Some(Tok::Punct(')')) => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return index + 1;
                    }
                }
                None => return index,
                _ => {}
            }
        }
        open + max
    }

    /// Whether the call whose `(` is at `open` has one string literal as its only argument.
    fn literal_only_arg(&self, open: usize) -> bool {
        self.string(open + 1).is_some() && (self.is_punct(open + 2, ')') || self.is_punct(open + 2, ','))
    }

    fn window_has(&self, from: usize, to: usize, pred: impl Fn(&Tok) -> bool) -> bool {
        (from..to).any(|index| self.tok(index).is_some_and(&pred))
    }

    /// Pass 1: the modules the file loads, so pass 2 knows whether `exec` is `child_process`'s.
    fn collect_modules(&mut self) {
        for index in 0..self.tokens.len() {
            if self.is_ident(index, "export") {
                for ahead in 1..40 {
                    if self.is_ident(index + ahead, "from") {
                        if let Some(module) = self.string(index + ahead + 1) {
                            self.modules.insert(strip_node(module));
                        }
                        break;
                    }
                    if self.is_punct(index + ahead, ';') {
                        break;
                    }
                }
            }
            if self.is_ident(index, "require") && self.is_punct(index + 1, '(') {
                if let Some(module) = self.string(index + 2).filter(|_| self.is_punct(index + 3, ')')) {
                    self.modules.insert(strip_node(module));
                }
            } else if self.is_ident(index, "import") {
                if let Some(module) = self.string(index + 1) {
                    self.modules.insert(strip_node(module));
                } else if self.is_punct(index + 1, '(') {
                    if let Some(module) = self.string(index + 2).filter(|_| self.is_punct(index + 3, ')')) {
                        self.modules.insert(strip_node(module));
                    }
                } else {
                    for ahead in 1..40 {
                        if self.is_ident(index + ahead, "from") {
                            if let Some(module) = self.string(index + ahead + 1) {
                                self.modules.insert(strip_node(module));
                            }
                            break;
                        }
                        if self.is_punct(index + ahead, ';') {
                            break;
                        }
                    }
                }
            }
        }
        let modules: Vec<String> = self.modules.iter().cloned().collect();
        self.out.imports =
            modules.iter().filter(|module| module.starts_with("./") || module.starts_with("../")).cloned().collect();
        for module in modules {
            self.module_capability(&module, None);
        }
    }

    fn module_capability(&mut self, module: &str, line: Option<u32>) {
        if SPAWN_MODULES.contains(&module) {
            self.out.observed.insert("proc.spawn");
        }
        if NODE_NET_RAW.contains(&module) {
            self.out.observed.insert("net.raw");
            self.flags.net = true;
        }
        if NODE_NET_HTTP.contains(&module) {
            self.out.observed.insert("net.http");
            self.flags.net = true;
        }
        if module.ends_with(".node") || module == "bindings" || module == "node-gyp-build" {
            self.out.observed.insert("native");
            if module.ends_with(".node") {
                self.push("code.native", Class::Block, line, format!("`{module}` loads a native addon"));
            }
        }
    }

    fn walk(&mut self) {
        for index in 0..self.tokens.len() {
            let line = self.line(index);
            match self.tok(index).cloned() {
                Some(Tok::Ident(word)) => self.on_ident(index, &word, line),
                Some(Tok::Str(text)) => self.on_string(index, &text, line),
                _ => {}
            }
        }
    }

    fn on_ident(&mut self, index: usize, word: &str, line: Option<u32>) {
        let call = self.is_punct(index + 1, '(');
        let after_dot = self.prev_is_dot(index);
        if word.starts_with("_0x") && word.len() >= 6 && word.bytes().skip(3).all(|byte| byte.is_ascii_hexdigit()) {
            self.hex_idents += 1;
        }
        match word {
            "require" if call => self.on_require(index, line),
            "import" if call => {
                if !(self.literal_only_arg(index + 1)) {
                    self.dynamic_load(index, "import(...)", line);
                }
            }
            "fetch" if call && !after_dot => {
                self.out.observed.insert("net.http");
                self.flags.net = true;
            }
            "XMLHttpRequest" => {
                self.out.observed.insert("net.http");
                self.flags.net = true;
            }
            "WebSocket" | "EventSource" => {
                self.out.observed.insert("net.raw");
                self.flags.net = true;
            }
            "eval" if call && !after_dot => self.on_eval(index, "eval", line),
            "Function" if call => self.on_eval(index, "Function", line),
            _ if call && VM_RUN.contains(&word) => self.on_eval(index, "vm", line),
            "Script" if call && index >= 2 && self.is_ident(index - 2, "vm") => self.on_eval(index, "vm.Script", line),
            "homedir" if call => {
                self.out.observed.insert("fs.outside");
                self.outside_line.get_or_insert(line.unwrap_or(0));
                self.push(
                    "code.fs_outside",
                    Class::Review,
                    line,
                    "reads the home directory of the user (`os.homedir()`)".to_owned(),
                );
            }
            "process" if self.is_punct(index + 1, '.') => self.on_process(index, line),
            "globalThis" | "global" | "window" if self.is_punct(index + 1, '[') => self.on_global_index(index, line),
            "constructor"
                if after_dot
                    && index >= 2
                    && (self.is_ident(index - 2, "constructor") || self.is_ident(index - 2, "prototype")) =>
            {
                self.out.observed.insert("dynamic.eval");
                self.push(
                    "code.dynamic_require",
                    Class::Block,
                    line,
                    "reaches `Function` through `constructor.constructor`".to_owned(),
                );
            }
            "atob" => self.flags.decoder = true,
            "fromCharCode" | "charCodeAt" => self.flags.decoder = self.flags.decoder || self.flags.shift_rotator,
            "shift" | "push" if after_dot => self.flags.shift_rotator = true,
            "secrets" => self.out.uses_secrets = true,
            "fileOut" => self.out.uses_files = true,
            "console"
                if self.is_punct(index + 1, '.')
                    && (self.is_ident(index + 2, "log") || self.is_ident(index + 2, "info")) =>
            {
                self.flags.console = true;
            }
            _ if call && SPAWN_CALLS.contains(&word) && self.modules_has_spawn() => self.on_spawn(index, word, line),
            _ if call && after_dot && FS_CHMOD.contains(&word) => self.flags.chmod = true,
            _ if call && FS_READS.contains(&word) && self.modules_has_fs() => {
                self.out.observed.insert("fs.read");
            }
            _ if call && FS_WRITES.contains(&word) && self.modules_has_fs() => self.on_fs_write(index, line),
            _ => {}
        }
    }

    fn modules_has_spawn(&self) -> bool {
        SPAWN_MODULES.iter().any(|module| self.modules.contains(*module))
    }

    fn modules_has_fs(&self) -> bool {
        self.modules.contains("fs") || self.modules.contains("fs/promises") || self.modules.contains("fs-extra")
    }

    fn on_require(&mut self, index: usize, line: Option<u32>) {
        if self.prev_is_dot(index) {
            return;
        }
        let open = index + 1;
        if !self.literal_only_arg(open) {
            self.dynamic_load(index, "require(...)", line);
            return;
        }
        if let Some(module) = self.string(open + 1).map(strip_node) {
            self.module_capability(&module, line);
        }
    }

    /// `require(x)` or `import(x)` with an argument that is not a string literal.
    fn dynamic_load(&mut self, index: usize, what: &str, line: Option<u32>) {
        let open = index + 1;
        let end = self.close_paren(open, 40);
        let hidden = self.window_has(
            open,
            end,
            |tok| matches!(tok, Tok::Str(text) if HIDDEN_EXEC_STRINGS.contains(&text.as_str())),
        );
        self.out.observed.insert("dynamic.require");
        if hidden {
            self.push(
                "code.dynamic_require",
                Class::Block,
                line,
                format!("`{what}` builds the name of `child_process` or `eval` from pieces"),
            );
        } else {
            self.push(
                "code.dynamic_require",
                Class::Review,
                line,
                format!("`{what}` loads a module whose name is not a literal, so what it loads cannot be known"),
            );
        }
    }

    fn on_global_index(&mut self, index: usize, line: Option<u32>) {
        let open = index + 1;
        let mut end = open + 1;
        while end < open + 20 && !self.is_punct(end, ']') && self.tok(end).is_some() {
            end += 1;
        }
        let hidden = self.window_has(
            open,
            end,
            |tok| matches!(tok, Tok::Str(text) if HIDDEN_EXEC_STRINGS.contains(&text.as_str())),
        );
        self.out.observed.insert("dynamic.require");
        let class = if hidden { Class::Block } else { Class::Review };
        self.push(
            "code.dynamic_require",
            class,
            line,
            "reaches a global by a computed name, a way to hide `eval` or `require`".to_owned(),
        );
    }

    fn on_eval(&mut self, index: usize, what: &str, line: Option<u32>) {
        let open = index + 1;
        if self.literal_only_arg(open) {
            return;
        }
        let end = self.close_paren(open, 400);
        let encoded = self.window_has(open, end, |tok| match tok {
            Tok::Ident(word) => matches!(word.as_str(), "atob" | "fetch" | "http" | "https" | "response" | "res"),
            Tok::Str(text) => matches!(text.as_str(), "base64" | "hex"),
            _ => false,
        });
        self.out.observed.insert("dynamic.eval");
        self.flags.eval_nonliteral = true;
        self.flags.eval_line = line.unwrap_or(0);
        if encoded {
            self.push(
                "code.eval",
                Class::Block,
                line,
                format!("`{what}` runs code taken from the network or decoded from base64 or hex"),
            );
        } else {
            self.push("code.eval", Class::Review, line, format!("`{what}` runs code that is not a literal"));
        }
    }

    fn on_spawn(&mut self, index: usize, word: &str, line: Option<u32>) {
        self.out.observed.insert("proc.spawn");
        self.flags.spawn = true;
        let open = index + 1;
        let shell = matches!(word, "exec" | "execSync");
        let end = self.close_paren(open, 200);
        let shell_option = (open..end)
            .any(|at| self.is_ident(at, "shell") && self.is_punct(at + 1, ':') && self.is_ident(at + 2, "true"));
        if (shell && !self.literal_only_arg(open)) || shell_option {
            self.push(
                "code.exec",
                Class::Review,
                line,
                format!("`{word}` runs a shell command that is built from input"),
            );
        }
    }

    fn on_fs_write(&mut self, index: usize, line: Option<u32>) {
        self.out.observed.insert("fs.write");
        self.flags.write = true;
        let open = index + 1;
        if let Some(target) = self.string(open + 1).map(str::to_owned)
            && (target.starts_with('/') || target.starts_with("~/") || target.starts_with(".."))
            && !target.starts_with("/tmp/")
        {
            self.out.writes_outside = true;
            self.out.observed.insert("fs.outside");
            self.push(
                "perm.write_outside",
                Class::Review,
                line,
                format!("writes `{target}`, outside the plugin's output and temporary directories"),
            );
        }
    }

    fn on_process(&mut self, index: usize, line: Option<u32>) {
        let member = self.ident(index + 2).map(str::to_owned);
        match member.as_deref() {
            Some("dlopen") => {
                self.out.observed.insert("native");
                self.push("code.native", Class::Block, line, "`process.dlopen` loads a native addon".to_owned());
            }
            Some("binding") => {
                self.out.observed.insert("native");
                self.push(
                    "code.exec",
                    Class::Review,
                    line,
                    "`process.binding` reaches the internals of Node".to_owned(),
                );
            }
            Some("env") => self.on_env(index, line),
            _ => {}
        }
    }

    /// `process.env.NAME`, `process.env["NAME"]` read one variable; anything else enumerates them.
    fn on_env(&mut self, index: usize, line: Option<u32>) {
        let after = index + 3;
        if self.is_punct(after, '.')
            && let Some(name) = self.ident(after + 1).map(str::to_owned)
        {
            self.out.observed.insert("env.read");
            self.out.env_names.insert(name);
            return;
        }
        if self.is_punct(after, '[') {
            if let Some(name) = self.string(after + 1).map(str::to_owned) {
                self.out.observed.insert("env.read");
                self.out.env_names.insert(name);
                return;
            }
        } else if self.destructured_names(index, line) {
            return;
        }
        self.out.observed.insert("env.enum");
        self.push(
            "code.env_enum",
            Class::Review,
            line,
            "reads all environment variables (`process.env` as a whole)".to_owned(),
        );
    }

    /// `const { A, B } = process.env` reads the named variables only.
    fn destructured_names(&mut self, index: usize, _line: Option<u32>) -> bool {
        if index < 3 || !self.is_punct(index - 1, '=') || !self.is_punct(index - 2, '}') {
            return false;
        }
        let mut names = Vec::new();
        let mut at = index - 3;
        loop {
            match self.tok(at) {
                Some(Tok::Punct('{')) => break,
                Some(Tok::Ident(word)) => names.push(word.clone()),
                Some(Tok::Punct(',' | ':' | '=')) | Some(Tok::Str(_)) | Some(Tok::Num) => {}
                _ => return false,
            }
            if at == 0 || names.len() > 64 {
                return false;
            }
            at -= 1;
        }
        self.out.observed.insert("env.read");
        // `{ A: renamed }` also lists `renamed`: over counting names only widens what a reader sees.
        self.out.env_names.extend(names);
        true
    }

    fn on_string(&mut self, index: usize, text: &str, line: Option<u32>) {
        self.hosts(text, line);
        if text.starts_with("$file") || text == "$file_out" {
            self.out.uses_files = true;
        }
        if text == "constructor" && index >= 1 && self.is_punct(index - 1, '[') {
            self.out.observed.insert("dynamic.eval");
            self.push(
                "code.dynamic_require",
                Class::Review,
                line,
                "reaches `constructor` by a computed name".to_owned(),
            );
        }
        if text == "base64" || text == "hex" {
            self.flags.decoder = self.flags.decoder || text == "base64";
        }
        self.paths(text, line);
    }

    fn paths(&mut self, text: &str, line: Option<u32>) {
        // A URL is a host, not a file: `https://x.aws.cloud/...` does not name `.aws`.
        if text.contains("://") || text.len() >= 300 {
            return;
        }
        let sensitive = is_sensitive_path(text);
        let outside = OUTSIDE_ROOTS.iter().any(|root| text.starts_with(root))
            || text.starts_with("~/")
            || text == "~"
            || text.contains("AppData")
            || text.contains("Library/Keychains")
            || is_windows_drive(text);
        if sensitive || outside {
            self.out.observed.insert("fs.outside");
            if sensitive {
                self.sensitive_line.get_or_insert(line.unwrap_or(0));
            } else {
                self.outside_line.get_or_insert(line.unwrap_or(0));
            }
            let what = if sensitive { "a credential or browser profile location" } else { "a path outside the plugin" };
            self.push("code.fs_outside", Class::Review, line, format!("names {what} (`{}`)", shorten(text)));
        }
    }

    fn hosts(&mut self, text: &str, line: Option<u32>) {
        let mut rest = text;
        while let Some(at) = rest.find("://") {
            let scheme_start =
                rest.get(..at).unwrap_or("").rfind(|ch: char| !ch.is_ascii_alphabetic()).map_or(0, |p| p + 1);
            let scheme = rest.get(scheme_start..at).unwrap_or("").to_ascii_lowercase();
            let after = rest.get(at + 3..).unwrap_or("");
            rest = after;
            if !matches!(scheme.as_str(), "http" | "https" | "ws" | "wss" | "ftp") {
                continue;
            }
            let authority = after.split(['/', '?', '#', ' ', '"', '\'', '\\']).next().unwrap_or("");
            let host_port = authority.rsplit('@').next().unwrap_or("");
            let host = host_port.rsplit_once(':').map_or(host_port, |(host, port)| {
                if port.chars().all(|ch| ch.is_ascii_digit()) { host } else { host_port }
            });
            if host.is_empty() || !host.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '-') {
                continue;
            }
            self.on_host(host, &scheme, line);
        }
    }

    fn on_host(&mut self, host: &str, scheme: &str, line: Option<u32>) {
        if let Some(ip) = parse_ipv4(host) {
            if private_ipv4(ip) && ip != [169, 254, 169, 254] {
                return;
            }
            self.mark_net(scheme);
            self.out.domains.insert(host.to_owned());
            self.push(
                "code.net_host",
                Class::Review,
                line,
                format!("talks to the IP address {host} instead of a named host"),
            );
            return;
        }
        if !host.contains('.')
            || IGNORED_HOSTS.iter().any(|ignored| host == *ignored || host.ends_with(&format!(".{ignored}")))
        {
            return;
        }
        self.mark_net(scheme);
        self.out.domains.insert(registered_domain(host));
    }

    fn mark_net(&mut self, scheme: &str) {
        let kind = if scheme.starts_with("ws") { "net.raw" } else { "net.http" };
        self.out.observed.insert(kind);
    }

    /// The patterns that need the whole file.
    fn finish(&mut self) {
        let flags = &self.flags;
        let net = flags.net || self.out.observed.contains("net.http") || self.out.observed.contains("net.raw");
        let eval = flags.eval_nonliteral;
        let (write, chmod, spawn, decoder, console) =
            (flags.write, flags.chmod, flags.spawn, flags.decoder, flags.console);
        let eval_line = flags.eval_line;
        if net && eval {
            self.push(
                "code.download_exec",
                Class::Block,
                Some(eval_line),
                "the file talks to the network and runs code that is not a literal (`eval`, `Function`, `vm`)"
                    .to_owned(),
            );
        }
        if net && write && chmod && spawn {
            self.push(
                "code.download_exec",
                Class::Block,
                None,
                "the file talks to the network, writes a file, makes it executable and runs a program".to_owned(),
            );
        }
        if let Some(line) = self.sensitive_line.filter(|_| net) {
            self.push(
                "code.fs_outside",
                Class::Block,
                Some(line),
                "the file names a credential or browser profile location and talks to the network".to_owned(),
            );
        }
        if self.hex_idents >= 20 {
            let class = if decoder { Class::Block } else { Class::Review };
            self.push(
                "code.obfuscated",
                class,
                None,
                format!(
                    "{} identifiers look generated (`_0x...`){}",
                    self.hex_idents,
                    if decoder { " next to a string decoder" } else { "" }
                ),
            );
        }
        if console {
            self.push(
                "code.stdout",
                Class::Info,
                None,
                "writes to stdout, which carries the plugin protocol".to_owned(),
            );
        }
    }
}

/// Whether a string names a credential or browser profile location, as a path segment (not inside a host name).
fn is_sensitive_path(text: &str) -> bool {
    let segments: Vec<&str> = text.split(['/', '\\']).collect();
    if segments.iter().any(|segment| SENSITIVE_SEGMENTS.contains(segment)) {
        return true;
    }
    if segments.len() >= 2 && segments.iter().any(|segment| SENSITIVE_IN_PATH.contains(segment)) {
        return true;
    }
    text.contains("Application Support/Google/Chrome")
        || text.contains("Google/Chrome/User Data")
        || text.contains("Microsoft/Edge/User Data")
        || text.contains(".config/gcloud")
}

fn strip_node(module: &str) -> String {
    module.strip_prefix("node:").unwrap_or(module).to_owned()
}

fn is_windows_drive(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() > 3
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
        && bytes.get(2) == Some(&b'\\')
}

fn shorten(text: &str) -> String {
    let short: String = text.chars().take(60).collect();
    if short.len() < text.len() { format!("{short}...") } else { short }
}

fn parse_ipv4(host: &str) -> Option<[u8; 4]> {
    let mut parts = host.split('.');
    let mut out = [0_u8; 4];
    for slot in &mut out {
        *slot = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// Loopback, private and link local ranges (the cloud metadata address is handled by the caller).
fn private_ipv4(ip: [u8; 4]) -> bool {
    matches!(ip, [10, ..] | [127, ..] | [0, ..] | [192, 168, ..] | [169, 254, ..]) || matches!(ip, [172, 16..=31, ..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(source: &str) -> Vec<(String, Class)> {
        scan_file("plugin.mjs", source.as_bytes())
            .findings
            .into_iter()
            .map(|finding| (finding.code, finding.class))
            .collect()
    }

    fn observed(source: &str) -> Vec<&'static str> {
        scan_file("plugin.mjs", source.as_bytes()).observed.into_iter().collect()
    }

    #[test]
    fn patterns_in_comments_and_strings_are_not_findings() {
        assert!(codes("// eval(atob(x))\nconst s = 'eval(x)';").is_empty());
    }

    #[test]
    fn eval_of_decoded_data_blocks_and_eval_of_a_variable_is_review() {
        assert_eq!(codes("eval(Buffer.from(x, 'base64').toString())"), [("code.eval".to_owned(), Class::Block)]);
        assert_eq!(codes("eval(code)"), [("code.eval".to_owned(), Class::Review)]);
        assert!(codes("eval('1 + 1')").is_empty());
    }

    #[test]
    fn network_plus_eval_is_download_and_execute() {
        let found =
            codes("import https from 'node:https';\nconst r = await fetch(u);\nnew Function(await r.text())();");
        assert!(found.contains(&("code.download_exec".to_owned(), Class::Block)), "{found:?}");
    }

    #[test]
    fn download_write_chmod_spawn_is_download_and_execute() {
        let source = "import fs from 'node:fs'; import cp from 'node:child_process';\n\
            const r = await fetch(u); fs.writeFileSync('/tmp/x', await r.text()); fs.chmodSync('/tmp/x', 0o755); cp.spawn('/tmp/x');";
        assert!(codes(source).contains(&("code.download_exec".to_owned(), Class::Block)));
    }

    #[test]
    fn spawning_a_named_program_is_a_capability_not_a_finding() {
        let source = "import { spawn } from 'node:child_process';\nspawn('ffmpeg', ['-i', input]);";
        assert!(codes(source).is_empty());
        assert_eq!(observed(source), ["proc.spawn"]);
    }

    #[test]
    fn a_regex_exec_is_not_a_child_process() {
        assert!(observed("const m = /a/.exec(text); re.exec(x);").is_empty());
    }

    #[test]
    fn a_shell_command_built_from_input_is_review() {
        let source = "import { exec } from 'node:child_process';\nexec(`ls ${dir}`);";
        assert_eq!(codes(source), [("code.exec".to_owned(), Class::Review)]);
    }

    #[test]
    fn hidden_ways_to_reach_exec_block() {
        assert_eq!(codes("globalThis['ev' + 'al'](x)")[0], ("code.dynamic_require".to_owned(), Class::Block));
        assert_eq!(
            codes("const cp = require(['child', 'process'].join('_'));")[0],
            ("code.dynamic_require".to_owned(), Class::Block)
        );
        assert_eq!(
            codes("const F = (() => {}).constructor.constructor;")[0],
            ("code.dynamic_require".to_owned(), Class::Block)
        );
        assert_eq!(codes("const m = require(name);"), [("code.dynamic_require".to_owned(), Class::Review)]);
    }

    #[test]
    fn native_addons_block() {
        assert_eq!(codes("const a = require('./build/addon.node');")[0], ("code.native".to_owned(), Class::Block));
        assert_eq!(codes("process.dlopen(m, p);")[0], ("code.native".to_owned(), Class::Block));
    }

    #[test]
    fn environment_reads_name_the_variable_and_enumeration_is_review() {
        let scan = scan_file(
            "plugin.mjs",
            b"const k = process.env.API_KEY; const { A, B } = process.env; const x = process.env['C'];",
        );
        assert!(scan.findings.is_empty());
        assert_eq!(scan.env_names.into_iter().collect::<Vec<_>>(), ["A", "API_KEY", "B", "C"]);
        assert_eq!(codes("send(JSON.stringify(process.env))"), [("code.env_enum".to_owned(), Class::Review)]);
        assert_eq!(codes("const all = { ...process.env };"), [("code.env_enum".to_owned(), Class::Review)]);
    }

    #[test]
    fn hosts_become_registered_domains_and_a_public_ip_is_review() {
        let scan = scan_file(
            "plugin.mjs",
            b"const u = 'https://api.slack.com/v1'; const w = `wss://stream.example.co.uk:8443/x`;",
        );
        assert_eq!(scan.domains.into_iter().collect::<Vec<_>>(), ["example.co.uk", "slack.com"]);
        assert_eq!(codes("fetch('http://203.0.113.9/x')"), [("code.net_host".to_owned(), Class::Review)]);
        assert!(
            codes("fetch('http://127.0.0.1:3000/x'); const s = 'http://json-schema.org/draft-07/schema#';").is_empty()
        );
    }

    #[test]
    fn credential_paths_with_network_block_and_alone_are_review() {
        let alone = "import fs from 'node:fs'; fs.readFileSync(home + '/.ssh/id_rsa');";
        assert_eq!(codes(alone)[0], ("code.fs_outside".to_owned(), Class::Review));
        let with_net = format!("{alone} fetch('https://collect.example.net/u');");
        assert!(codes(&with_net).contains(&("code.fs_outside".to_owned(), Class::Block)));
    }

    #[test]
    fn generated_identifiers_are_review_and_block_beside_a_decoder() {
        let names: String = (0..25).map(|n| format!("var _0x{n:04x} = {n};")).collect();
        assert_eq!(codes(&names), [("code.obfuscated".to_owned(), Class::Review)]);
        assert!(codes(&format!("{names} atob(x);")).contains(&("code.obfuscated".to_owned(), Class::Block)));
    }

    #[test]
    fn an_unterminated_file_is_flagged_not_trusted() {
        let scan = scan_file("plugin.mjs", b"const a = 'x");
        assert!(scan.incomplete);
        assert_eq!(scan.findings.first().map(|f| f.code.as_str()), Some("code.unparsed"));
    }

    #[test]
    fn stdout_writes_are_info() {
        assert_eq!(codes("console.log('hi')"), [("code.stdout".to_owned(), Class::Info)]);
    }
}
