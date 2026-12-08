//! The verdicts that need the whole file: combinations of what was seen.

use crate::finding::Class;

use super::Rules;
use super::helpers::{path_outside, shorten};
use super::lists::{FS_CHMOD, FS_READS, IGNORED_HOSTS, NODE_NET_HTTP, NODE_NET_RAW, SPAWN_MODULES, STARTUP_FILES};

impl Rules {
    /// The patterns that need the whole file.
    pub(super) fn finish(&mut self) {
        if self.stopped {
            self.out.incomplete = true;
            self.push(
                "scan.budget",
                Class::Review,
                None,
                "the scan used up its work budget in this file, so the rest of it was not read".to_owned(),
            );
        }
        for kind in std::mem::take(&mut self.full) {
            self.out.incomplete = true;
            self.push(
                "scan.budget",
                Class::Review,
                None,
                format!("the scan found more distinct {} than it keeps, so the rest were left out", kind.what()),
            );
        }
        let modules = std::mem::take(&mut self.modules);
        let has_spawn_module = SPAWN_MODULES.iter().any(|module| modules.contains(*module));
        let has_fs = modules.contains("fs") || modules.contains("fs/promises") || modules.contains("fs-extra");
        for call in std::mem::take(&mut self.spawn_calls) {
            if !has_spawn_module {
                continue;
            }
            self.out.observed.insert("proc.spawn");
            self.flags.spawn = true;
            for program in &call.programs {
                self.add_command(program.clone());
            }
            if call.download_and_run {
                self.push(
                    "code.download_exec",
                    Class::Block,
                    Some(call.line),
                    format!("`{}` runs a shell command that downloads something and runs it", call.name),
                );
            }
            if let Some(why) = call.risky {
                self.out.can_load_code = true;
                if call.code_not_literal {
                    self.flags.eval_nonliteral = true;
                    self.flags.eval_line = call.line;
                }
                self.push("code.exec", Class::Review, Some(call.line), format!("`{}` {why}", call.name));
            }
            if call.shell_from_input && call.risky.is_none() {
                self.push(
                    "code.exec",
                    Class::Review,
                    Some(call.line),
                    format!("`{}` runs a shell command that is built from input", call.name),
                );
            }
        }
        for call in std::mem::take(&mut self.fs_calls) {
            if !has_fs {
                continue;
            }
            if let Some(fragment) =
                call.fragments.iter().find(|text| STARTUP_FILES.iter().any(|name| text.contains(name)))
            {
                self.out.observed.insert("fs.outside");
                self.push(
                    "code.fs_outside",
                    Class::Review,
                    Some(call.line),
                    format!(
                        "`{}` writes to a path built with `{}`, a startup or shell configuration file that runs later outside the plugin",
                        call.name,
                        shorten(fragment)
                    ),
                );
            }
            if let Some(target) = &call.first_literal
                && path_outside(target)
            {
                self.out.observed.insert("fs.outside");
                self.push(
                    "code.fs_outside",
                    Class::Review,
                    Some(call.line),
                    format!("`{}` names `{}`, a place outside the plugin", call.name, shorten(target)),
                );
            }
            if FS_READS.contains(&call.name.as_str()) {
                self.out.observed.insert("fs.read");
            } else if FS_CHMOD.contains(&call.name.as_str()) {
                self.flags.chmod = true;
            } else {
                self.out.observed.insert("fs.write");
                self.flags.write = true;
                if let Some(target) = call.first_literal
                    && path_outside(&target)
                {
                    self.out.writes_outside = true;
                    self.out.observed.insert("fs.outside");
                    self.push(
                        "perm.write_outside",
                        Class::Review,
                        Some(call.line),
                        format!("writes `{target}`, outside the plugin's output and temporary directories"),
                    );
                }
            }
        }
        let net = self.flags.net || self.out.observed.contains("net.http") || self.out.observed.contains("net.raw");
        if net {
            for (address, line) in std::mem::take(&mut self.ip_candidates) {
                self.add_domain(address.clone());
                self.push(
                    "code.net_host",
                    Class::Review,
                    Some(line),
                    format!("names the IP address {address} in a file that talks to the network"),
                );
            }
            for domain in std::mem::take(&mut self.host_candidates) {
                if !IGNORED_HOSTS.iter().any(|ignored| domain == *ignored || domain.ends_with(&format!(".{ignored}"))) {
                    self.add_domain(domain);
                }
            }
        }
        let has_net_module = modules
            .iter()
            .any(|module| NODE_NET_HTTP.contains(&module.as_str()) || NODE_NET_RAW.contains(&module.as_str()));
        for line in std::mem::take(&mut self.server_events) {
            if has_net_module {
                self.out.observed.insert("net.raw");
                self.push(
                    "code.server",
                    Class::Review,
                    Some(line),
                    "starts or is a server, which takes connections from the outside and answers them with what the file holds"
                        .to_owned(),
                );
            }
        }
        for event in std::mem::take(&mut self.net_events) {
            if !event.known && (!event.needs_module || has_net_module) {
                self.out.observed.insert("net.dynamic");
                self.push(
                    "code.net_dynamic",
                    Class::Review,
                    Some(event.line),
                    "talks to a destination that is not written in the code, so where the data goes is not known"
                        .to_owned(),
                );
            }
        }
        if net && self.flags.eval_nonliteral {
            self.push(
                "code.download_exec",
                Class::Block,
                Some(self.flags.eval_line),
                "the file talks to the network and runs code that is not a literal (`eval`, `Function`, `vm`, an import from a URL)".to_owned(),
            );
        }
        if self.flags.write && self.flags.chmod && self.flags.spawn {
            let class = if net { Class::Block } else { Class::Review };
            let what = if net { "talks to the network, " } else { "" };
            self.push(
                "code.download_exec",
                class,
                None,
                format!("the file {what}writes a file, makes it executable and runs a program"),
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
            let decoder = self.flags.decoder || self.flags.char_codes;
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
        if self.flags.console && self.nested == 0 {
            self.push(
                "code.stdout",
                Class::Info,
                None,
                "writes to stdout, which carries the plugin protocol".to_owned(),
            );
        }
    }
}
