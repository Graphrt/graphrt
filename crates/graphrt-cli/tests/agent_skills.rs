//! The skills for coding agents in `skills/` stay true to the binary: every
//! workflow they show validates (or fails with the code they say), every
//! command they run works and prints what they claim, and every `graphrt`
//! command and flag they name exists (`scripts/check-agent-skills.py`). Their
//! installer copies them where coding agents read skills.
//!
//! The skills use `graphrt eval` and `graphrt skill`, which the release
//! binaries have: the check needs those cargo features.
#![cfg(all(feature = "eval", feature = "skills"))]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn every_example_of_the_agent_skills_works() {
    let output = Command::new("python3")
        .arg(repo().join("scripts/check-agent-skills.py"))
        .arg("--graphrt")
        .arg(env!("CARGO_BIN_EXE_graphrt"))
        .output()
        .expect("python3 runs scripts/check-agent-skills.py");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}{stderr}");
    assert!(stdout.contains("workflow(s) validated"), "{stdout}{stderr}");
}

#[cfg(unix)]
#[test]
fn the_installer_copies_the_skills_for_each_agent() {
    let project = std::env::temp_dir().join(format!("graphrt-agent-skills-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&project);
    std::fs::create_dir_all(project.join(".claude/skills/someone-else")).unwrap();
    let install = |extra: &[&str]| {
        let output = Command::new("sh")
            .arg(repo().join("skills/install.sh"))
            .arg("--project")
            .arg(&project)
            .args(extra)
            .output()
            .expect("sh runs skills/install.sh");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    };

    install(&["--agents-md"]);
    for agent in [".claude/skills", ".agents/skills"] {
        for skill in ["graphrt", "graphrt-workflows", "graphrt-plugins", "graphrt-agents", "graphrt-debugging"] {
            let manifest = project.join(agent).join(skill).join("SKILL.md");
            assert!(manifest.is_file(), "{} is missing", manifest.display());
        }
        assert!(project.join(agent).join("graphrt-workflows/references/patterns.md").is_file());
    }
    let agents_md = std::fs::read_to_string(project.join("AGENTS.md")).unwrap();
    assert!(agents_md.contains("graphrt validate"), "{agents_md}");

    install(&["--uninstall"]);
    assert!(!project.join(".claude/skills/graphrt").exists());
    assert!(!project.join(".agents/skills/graphrt-agents").exists());
    assert!(project.join(".claude/skills/someone-else").is_dir(), "other skills stay");
    assert!(project.join("AGENTS.md").is_file(), "uninstall keeps the project's AGENTS.md");
    let _ = std::fs::remove_dir_all(&project);
}
