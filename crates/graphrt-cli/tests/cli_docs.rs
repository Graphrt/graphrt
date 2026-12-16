//! The CLI reference against the binary: every flag of a stable command shows
//! up in `docs/cli.md`, and every stable command says what it does in `--help`.
//! A flag added without a line in the reference fails here, so what the
//! document promises is what the binary has.
#![cfg(all(
    feature = "eval",
    feature = "rag",
    feature = "plugins",
    feature = "plugin-run",
    feature = "plugin-check",
    feature = "skills",
    feature = "learning",
    feature = "memory"
))]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Command;

/// The commands of 1.x that `docs/stability.md` lists as stable beyond `run`, `serve`,
/// `validate` and `bundle`.
const STABLE_COMMANDS: &[&[&str]] = &[
    &["eval"],
    &["nodes"],
    &["schema"],
    &["inspect"],
    &["plugin", "list"],
    &["plugin", "install"],
    &["plugin", "search"],
    &["plugin", "remove"],
    &["plugin", "info"],
    &["plugin", "run"],
    &["plugin", "check"],
    &["plugin", "new"],
    &["skill", "list"],
    &["skill", "inspect"],
    &["skill", "install"],
    &["skill", "search"],
    &["skill", "draft"],
    &["skill", "grant"],
    &["skill", "enable"],
    &["skill", "disable"],
    &["skill", "remove"],
    &["learn", "list"],
    &["learn", "add"],
    &["learn", "approve"],
    &["learn", "reject"],
    &["learn", "retire"],
    &["learn", "promote"],
    &["learn", "delete"],
    &["learn", "edit"],
    &["learn", "forget"],
    &["learn", "feedback"],
    &["learn", "distill"],
    &["learn", "policy"],
    &["learn", "audit"],
    &["memory", "list"],
    &["memory", "add"],
    &["memory", "approve"],
    &["memory", "reject"],
    &["memory", "forget"],
    &["memory", "export"],
    &["memory", "forget-user"],
    &["memory", "audit"],
    &["kb", "ingest"],
    &["kb", "query"],
    &["kb", "sync"],
];

fn reference() -> String {
    std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/cli.md")).expect("docs/cli.md")
}

/// Every `--long-flag` a `--help` text lists: the option spec at the start of a line
/// (`-j, --concurrency <N>`), not a flag that a description mentions.
fn flags_of(help: &str) -> BTreeSet<String> {
    let mut flags = BTreeSet::new();
    for line in help.lines() {
        let line = line.trim_start();
        if !line.starts_with('-') {
            continue;
        }
        let spec = line.split("  ").next().unwrap_or_default();
        for part in spec.split(", ") {
            let Some(rest) = part.strip_prefix("--") else { continue };
            let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
            if !name.is_empty() {
                flags.insert(format!("--{name}"));
            }
        }
    }
    flags
}

/// Whether the text names `flag` as a whole word: `--keep-old` is not `--keep-older`.
fn mentions(docs: &str, flag: &str) -> bool {
    docs.match_indices(flag).any(|(at, _)| {
        docs[at + flag.len()..].chars().next().is_none_or(|next| !(next.is_ascii_alphanumeric() || next == '-'))
    })
}

#[test]
fn every_flag_of_a_stable_command_is_in_the_cli_reference() {
    let docs = reference();
    let mut undocumented = Vec::new();
    let mut checked = 0;
    for command in STABLE_COMMANDS {
        let out = Command::new(env!("CARGO_BIN_EXE_graphrt"))
            .args(*command)
            .arg("--help")
            .env("HOME", std::env::temp_dir())
            .output()
            .expect("run --help");
        assert!(out.status.success(), "graphrt {} --help failed", command.join(" "));
        let help = String::from_utf8_lossy(&out.stdout);
        assert!(
            help.lines().next().is_some_and(|line| !line.trim().is_empty()),
            "graphrt {}: no description",
            command.join(" ")
        );
        for flag in flags_of(&help) {
            if matches!(flag.as_str(), "--help" | "--version") {
                continue;
            }
            checked += 1;
            if !mentions(&docs, &flag) {
                undocumented.push(format!("graphrt {} {flag}", command.join(" ")));
            }
        }
    }
    assert!(checked > 150, "the --help parser found only {checked} flags");
    assert!(undocumented.is_empty(), "flags missing from docs/cli.md:\n{}", undocumented.join("\n"));
}

#[test]
fn the_reference_has_a_section_for_every_stable_command() {
    let docs = reference();
    for heading in [
        "## `graphrt eval`",
        "## `graphrt inspect`",
        "## `graphrt schema`",
        "## `graphrt nodes`",
        "## `graphrt plugin`",
        "## `graphrt kb`",
        "## `graphrt memory`",
        "## `graphrt skill`",
        "## `graphrt learn`",
    ] {
        assert!(docs.contains(heading), "docs/cli.md has no `{heading}`");
    }
}
