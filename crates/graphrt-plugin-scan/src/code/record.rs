//! Where the rules write down what they found: findings, capabilities and the limits on them.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::finding::{Class, Finding};

use super::{Budget, FileScan, Flags, MAX_PER_CODE_AND_FILE, Rules, SetKind};

impl Rules {
    pub(super) fn new(path: &str, source: &str, nested: u8, budget: &Arc<Budget>) -> Self {
        let mut line_starts = vec![0];
        line_starts.extend(source.bytes().enumerate().filter(|(_, byte)| *byte == b'\n').map(|(at, _)| at + 1));
        Self {
            path: path.to_owned(),
            line_starts,
            out: FileScan::default(),
            counts: Vec::new(),
            modules: BTreeSet::new(),
            spawn_calls: Vec::new(),
            fs_calls: Vec::new(),
            sensitive_line: None,
            hex_idents: 0,
            env_enumerating: 0,
            flags: Flags::default(),
            nested,
            locals: HashSet::new(),
            strict: false,
            host_candidates: Vec::new(),
            ip_candidates: Vec::new(),
            net_events: Vec::new(),
            bindings: HashMap::new(),
            direct_idents: HashSet::new(),
            direct_members: HashSet::new(),
            budget: Arc::clone(budget),
            visited: 0,
            stopped: false,
            full: Vec::new(),
            judged_loads: HashSet::new(),
            server_events: Vec::new(),
            declared: HashSet::new(),
            process_aliases: HashSet::new(),
            function_depth: 0,
            in_import: false,
        }
    }

    pub(super) fn line(&self, offset: u32) -> u32 {
        let at = self.line_starts.partition_point(|start| *start <= offset as usize);
        u32::try_from(at).unwrap_or(u32::MAX)
    }

    fn note_full(&mut self, kind: SetKind) {
        if !self.full.iter().any(|seen| seen.what() == kind.what()) {
            if matches!(kind, SetKind::Domains) {
                // The names that were not kept were hosts the code talks to.
                self.net("net.http");
            }
            self.full.push(kind);
        }
    }

    /// A domain, an address or a host name found: kept once, and only while the scan has room for it.
    pub(super) fn add_domain(&mut self, domain: String) {
        if self.out.domains.contains(&domain) {
            return;
        }
        if self.budget.take(SetKind::Domains) {
            self.out.domains.insert(domain);
        } else {
            self.note_full(SetKind::Domains);
        }
    }

    pub(super) fn add_env(&mut self, name: String) {
        if self.out.env_names.contains(&name) {
            return;
        }
        if self.budget.take(SetKind::Env) {
            self.out.env_names.insert(name);
        } else {
            self.note_full(SetKind::Env);
        }
    }

    pub(super) fn add_command(&mut self, program: String) {
        if self.out.commands.contains(&program) {
            return;
        }
        if self.budget.take(SetKind::Commands) {
            self.out.commands.insert(program);
        } else {
            self.note_full(SetKind::Commands);
        }
    }

    pub(super) fn add_mention(&mut self, text: String) {
        if self.out.mentions.contains(&text) {
            return;
        }
        if self.budget.take(SetKind::Mentions) {
            self.out.mentions.insert(text);
        } else {
            self.note_full(SetKind::Mentions);
        }
    }

    /// Whether names of hosts are still being kept (when not, the cost of reading them is not paid either).
    pub(super) fn domains_full(&self) -> bool {
        self.full.iter().any(|kind| matches!(kind, SetKind::Domains))
    }

    pub(super) fn push(&mut self, code: &'static str, class: Class, line: Option<u32>, message: String) {
        match self.counts.iter_mut().find(|entry| entry.0 == code) {
            Some(entry) if entry.1 >= MAX_PER_CODE_AND_FILE => return,
            Some(entry) => entry.1 += 1,
            None => self.counts.push((code, 1)),
        }
        self.out.findings.push(Finding::new(code, class, message).at(&self.path, line));
    }
}
