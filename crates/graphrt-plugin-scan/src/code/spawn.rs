//! Calls that start a program: what makes one riskier than a named program, and the probe that reads its arguments.

use oxc_ast::ast::{Argument, Expression, IdentifierReference, ObjectPropertyKind, StringLiteral};
use oxc_ast_visit::{Visit, walk};

use crate::fold::fold;

const INTERPRETERS: [&str; 17] = [
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "cmd",
    "powershell",
    "pwsh",
    "node",
    "nodejs",
    "python",
    "python3",
    "perl",
    "ruby",
    "php",
    "deno",
    "bun",
];

/// Programs that move data or open a shell onto the network, or print the environment.
const NETWORK_TOOLS: [&str; 14] =
    ["curl", "wget", "nc", "ncat", "netcat", "socat", "telnet", "ssh", "scp", "sftp", "ftp", "tftp", "env", "printenv"];

/// Pieces of a shell command that download and run, open a reverse shell or decode and run.
const SHELL_DANGER: [&str; 11] = [
    "| sh",
    "|sh",
    "| bash",
    "|bash",
    "/dev/tcp",
    "nc -e",
    "base64 -d",
    "base64 --decode",
    "mkfifo",
    "-encodedcommand",
    "-enc ",
];

/// Programs that change the system, handle credentials, run containers or move data to a service. A literal
/// command that names one is `review`, and every program a plugin starts is a capability.
const SYSTEM_PROGRAMS: [&str; 45] = [
    "rm",
    "dd",
    "mkfs",
    "shred",
    "docker",
    "podman",
    "kubectl",
    "sudo",
    "su",
    "doas",
    "crontab",
    "at",
    "launchctl",
    "systemctl",
    "defaults",
    "security",
    "certutil",
    "mshta",
    "regsvr32",
    "rundll32",
    "bitsadmin",
    "wscript",
    "cscript",
    "schtasks",
    "reg",
    "chmod",
    "chown",
    "chattr",
    "xmrig",
    "minerd",
    "cpuminer",
    "nmap",
    "masscan",
    "openssl",
    "aws",
    "az",
    "gcloud",
    "gsutil",
    "rclone",
    "rsync",
    "osascript",
    "msiexec",
    "wmic",
    "vssadmin",
    "bcdedit",
];

const CODE_FLAGS: [&str; 11] =
    ["-e", "--eval", "-p", "--print", "-c", "-enc", "-encodedcommand", "-command", "/c", "-r", "--require"];

/// Why a call that starts a program starts more than a named program: the command is not a literal, it is an
/// interpreter, or a flag hands it code. And whether the code or command it runs is not in the file.
pub(super) fn spawn_risk(
    first: Option<&Expression<'_>>,
    arguments: &[Argument<'_>],
    shell: bool,
) -> (Option<&'static str>, bool, Vec<String>) {
    let mut probe = Probe::default();
    for argument in arguments {
        probe.visit_argument(argument);
    }
    let command = first.and_then(fold);
    let programs: Vec<String> = match &command {
        Some(text) if shell => shell_programs(text),
        Some(text) => vec![program_name(text.split_whitespace().next().unwrap_or(""))],
        None => vec!["*".to_owned()],
    };
    let all_literal = arguments.iter().all(|argument| match argument {
        Argument::ObjectExpression(_) => true,
        Argument::ArrayExpression(array) => array
            .elements
            .iter()
            .all(|element| element.as_expression().is_some_and(|expression| fold(expression).is_some())),
        other => other.as_expression().is_some_and(|expression| fold(expression).is_some()),
    });
    let flag = probe.strings.iter().any(|text| CODE_FLAGS.contains(&text.to_ascii_lowercase().as_str()));
    let danger = command.iter().chain(probe.strings.iter()).any(|text| {
        let lower = text.to_ascii_lowercase();
        SHELL_DANGER.iter().any(|piece| lower.contains(piece))
    });
    let named = |list: &[&str]| programs.iter().any(|name| list.contains(&name.as_str()));
    let interpreter = named(&INTERPRETERS);
    let risky = if command.is_none() {
        Some("runs a command that is not a literal")
    } else if interpreter {
        Some("starts an interpreter, which runs code that is not a named program")
    } else if named(&NETWORK_TOOLS) {
        Some("starts a program that moves data over the network or prints the environment")
    } else if named(&SYSTEM_PROGRAMS) {
        Some("starts a program that changes the system, handles credentials or moves data to a service")
    } else if danger {
        Some("runs a command that downloads and runs, decodes and runs, or opens a shell on the network")
    } else if flag {
        Some("hands code to a program with a flag such as `-e` or `-c`")
    } else {
        None
    };
    // Code that is handed to a program and is not in the file (with the network, download and execute).
    (risky, (interpreter || flag) && !all_literal, programs)
}

/// `/usr/bin/git`, `C:\\x\\git.exe` to `git`.
fn program_name(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word).to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_owned()
}

/// The programs a shell command line starts: the first word of each part of a pipeline or a list.
fn shell_programs(command: &str) -> Vec<String> {
    let mut programs = Vec::new();
    let normalised = command.replace("&&", ";").replace("||", ";").replace("$(", ";");
    for part in normalised.split([';', '|', '&', '\n', '(', ')', '`']) {
        let word = part.split_whitespace().find(|word| !word.contains('=') || word.starts_with('/'));
        if let Some(word) = word {
            let name = program_name(word);
            if !name.is_empty() && !programs.contains(&name) {
                programs.push(name);
            }
        }
    }
    programs
}

pub(super) fn has_shell_true(argument: &Argument<'_>) -> bool {
    let Argument::ObjectExpression(object) = argument else { return false };
    object.properties.iter().any(|property| match property {
        ObjectPropertyKind::ObjectProperty(property) => {
            property.key.is_specific_id("shell")
                && matches!(&property.value, Expression::BooleanLiteral(value) if value.value)
        }
        ObjectPropertyKind::SpreadProperty(_) => false,
    })
}

/// Collects the identifiers and strings under an expression. It looks at no more than `PROBE_NODES` nodes: it runs
/// for every call, and without a bound a deeply nested call would be read once per level.
#[derive(Default)]
pub(super) struct Probe {
    pub(super) encoded: bool,
    pub(super) strings: Vec<String>,
    pub(super) nodes: u32,
}

const PROBE_NODES: u32 = 256;

impl<'a> Visit<'a> for Probe {
    fn visit_expression(&mut self, it: &Expression<'a>) {
        if self.nodes < PROBE_NODES {
            self.nodes += 1;
            walk::walk_expression(self, it);
        }
    }

    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        if matches!(it.name.as_str(), "atob" | "fetch" | "http" | "https" | "response" | "res") {
            self.encoded = true;
        }
    }

    fn visit_template_element(&mut self, it: &oxc_ast::ast::TemplateElement<'a>) {
        if let Some(cooked) = &it.value.cooked
            && self.strings.len() < 64
        {
            self.strings.push(cooked.as_str().to_owned());
        }
    }

    fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
        if matches!(it.value.as_str(), "base64" | "hex") {
            self.encoded = true;
        }
        if self.strings.len() < 64 {
            self.strings.push(it.value.as_str().to_owned());
        }
    }
}
