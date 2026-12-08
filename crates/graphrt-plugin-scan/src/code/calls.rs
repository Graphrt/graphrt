//! Member calls and the calls that start a program.

use oxc_ast::ast::Argument;
use oxc_ast_visit::Visit;

use crate::finding::Class;
use crate::fold::fold;

use super::lists::{FS_CHMOD, FS_READS, FS_WRITES, GLOBALS, PROCESS_SAFE, SPAWN_CALLS, VM_RUN};
use super::spawn::{Probe, has_shell_true, spawn_risk};
use super::{FsCall, Rules, SpawnCall};

impl Rules {
    /// `object.property` (or `object["property"]`), the object being a plain name.
    pub(super) fn named_member(&mut self, object: &str, property: &str, line: u32, span_start: u32, direct: bool) {
        let _ = span_start;
        // `import p from 'node:process'` and `const p = require('process')`: `p.x` is `process.x`.
        let object = if self.process_aliases.contains(object) { "process" } else { object };
        if GLOBALS.contains(&object) {
            // `globalThis.fetch` is `fetch`. A global that is not on the list of safe ones, or judged by a rule of its
            // own, is `review`.
            self.ident_value(property, line, direct);
            self.global_name(property, true, line);
            return;
        }
        match object {
            "process" => match property {
                "env" => self.env(None, line),
                safe if PROCESS_SAFE.contains(&safe) => {}
                other => {
                    // The named ones keep their findings (`dlopen` is `block`), every other member is `review`.
                    self.property(other, line);
                    self.out.can_load_code = true;
                    self.push(
                        "code.process",
                        Class::Review,
                        Some(line),
                        format!("uses `process.{other}`, a member of `process` that is not on the list of safe ones"),
                    );
                }
            },
            // CommonJS: `require` and `module` are objects of the loader, and only a few members are safe.
            "require" if property == "resolve" => {}
            "require" => self.loader_member("require", property, line),
            "module" if property == "exports" => {}
            "module" => self.loader_member("module", property, line),
            "console" => {
                if matches!(property, "log" | "info") {
                    self.flags.console = true;
                }
            }
            "Reflect" | "Proxy" | "WebAssembly" => {
                self.ident_value(object, line, true);
                self.property(property, line);
            }
            _ => {
                self.property(property, line);
                if object.starts_with("_0x") {
                    self.hex_idents += 1;
                }
            }
        }
    }

    /// `os.homedir()`: the home directory of the user is outside the plugin.
    pub(super) fn homedir(&mut self, name: &str, line: u32) {
        if name == "homedir" {
            self.out.observed.insert("fs.outside");
            self.push(
                "code.fs_outside",
                Class::Review,
                Some(line),
                "reads the home directory of the user (`os.homedir()`)".to_owned(),
            );
        }
    }

    pub(super) fn record_call(&mut self, name: &str, arguments: &[Argument<'_>], line: u32) {
        if SPAWN_CALLS.contains(&name) {
            let first = arguments.first().and_then(Argument::as_expression);
            let literal = first.is_some_and(|expression| fold(expression).is_some());
            let shell_command = matches!(name, "exec" | "execSync") && !literal;
            let shell_option = arguments.iter().any(has_shell_true);
            let download_and_run = first.and_then(fold).is_some_and(|command| {
                let (downloads, runs) = crate::deps::download_and_run(&command);
                downloads && runs
            });
            let shell = matches!(name, "exec" | "execSync") || shell_option;
            let (risky, code_not_literal, programs) = spawn_risk(first, arguments, shell);
            self.spawn_calls.push(SpawnCall {
                programs,
                name: name.to_owned(),
                line,
                shell_from_input: shell_command || shell_option,
                download_and_run,
                risky,
                code_not_literal,
            });
        } else if matches!(name, "createServer" | "createSecureServer" | "listen") {
            self.server_events.push(line);
        } else if FS_READS.contains(&name) || FS_WRITES.contains(&name) || FS_CHMOD.contains(&name) {
            let first_literal = arguments.first().and_then(Argument::as_expression).and_then(fold);
            let mut fragments = Vec::new();
            if FS_WRITES.contains(&name) {
                for argument in arguments.iter().take(2) {
                    let mut probe = Probe::default();
                    probe.visit_argument(argument);
                    fragments.extend(probe.strings);
                }
            }
            self.fs_calls.push(FsCall { name: name.to_owned(), line, first_literal, fragments });
        } else if name == "chdir" {
            self.out.observed.insert("fs.outside");
            self.push(
                "code.fs_outside",
                Class::Review,
                Some(line),
                "changes the working directory, so a relative path afterwards is not inside the plugin".to_owned(),
            );
        } else if VM_RUN.contains(&name) {
            self.eval_call(&format!("`{name}`"), arguments, line);
        }
    }
}
