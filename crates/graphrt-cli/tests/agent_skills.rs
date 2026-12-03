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

/// Run from a download (`curl | sh`), the installer deletes its temporary copy
/// when it ends, so the message about a kept `AGENTS.md` names the raw URL of
/// the template. From a checkout or `--from` the local path stays.
#[cfg(unix)]
#[test]
fn the_installer_points_a_kept_agents_md_at_a_template_that_outlives_it() {
    let root = std::env::temp_dir().join(format!("graphrt-agent-skills-kept-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    let bin = root.join("bin");
    let lone = root.join("lone");
    for dir in [&project, &bin, &lone] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(project.join("AGENTS.md"), "mine\n").unwrap();
    // The installer alone, so it finds no skills next to itself and downloads.
    let script = lone.join("install.sh");
    std::fs::copy(repo().join("skills/install.sh"), &script).unwrap();
    // A stand-in for curl that serves this checkout's skills as the tarball.
    let curl = bin.join("curl");
    std::fs::write(
        &curl,
        format!(
            "#!/bin/sh\nwhile [ $# -gt 0 ]; do [ \"$1\" = -o ] && out=\"$2\"; shift; done\n\
             stage=$(mktemp -d) && mkdir \"$stage/graphrt-main\" && \
             cp -R \"{}\" \"$stage/graphrt-main/skills\" && \
             tar -czf \"$out\" -C \"$stage\" graphrt-main && rm -rf \"$stage\"\n",
            repo().join("skills").display()
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let run = |script: &Path, extra: &[&str], with_fake_curl: bool| {
        let mut command = Command::new("sh");
        command.arg(script).arg("--project").arg(&project).arg("--agents-md").args(extra);
        if with_fake_curl {
            command.env("PATH", &path);
        }
        let output = command.output().expect("sh runs the installer");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
    };

    let downloaded = run(&script, &["--ref", "v9.9.9"], true);
    let url = "https://raw.githubusercontent.com/Graphrt/graphrt/v9.9.9/skills/graphrt/assets/AGENTS.md";
    assert!(downloaded.contains(&format!("(template: {url})")), "{downloaded}");

    let skills = repo().join("skills");
    let checkout = run(&skills.join("install.sh"), &[], false);
    let local = skills.join("graphrt/assets/AGENTS.md");
    assert!(checkout.contains(&format!("(template: {})", local.display())), "{checkout}");
    assert!(!checkout.contains("raw.githubusercontent.com"), "{checkout}");

    let from = run(&script, &["--from", skills.to_str().unwrap()], false);
    assert!(from.contains(&format!("(template: {})", local.display())), "{from}");

    assert_eq!(std::fs::read_to_string(project.join("AGENTS.md")).unwrap(), "mine\n");
    let _ = std::fs::remove_dir_all(&root);
}
