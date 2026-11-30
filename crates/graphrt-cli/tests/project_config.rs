//! `graphrt run` with a project config (`graphrt.yaml`): the env file and the
//! budgets it names are used without flags, from any current directory, a
//! shared env file is refused, and `sys.workflow_dir` / `sys.run_dir` are set.
#![cfg(feature = "project")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const WORKFLOW: &str = r#"version: "1"
name: where
env:
  - { name: GREETING, type: string, value: unset }
graph:
  nodes:
    - { id: start, type: start }
    - id: end
      type: end
      outputs:
        - { variable: greeting, value_selector: [env, GREETING] }
        - { variable: workflow_dir, value_selector: [sys, workflow_dir] }
        - { variable: run_dir, value_selector: [sys, run_dir] }
  edges:
    - { source: start, target: end }
"#;

/// A project: `graphrt.yaml` at the root, the workflow in `workflows/`, the
/// env file in `secrets/` with `mode`.
fn project(tag: &str, config: &str, mode: u32) -> PathBuf {
    let root = graphrt_core::private_fs::create_fresh_temp_dir(&format!("graphrt-project-{tag}")).unwrap();
    std::fs::create_dir_all(root.join("workflows")).unwrap();
    std::fs::create_dir_all(root.join("secrets")).unwrap();
    std::fs::write(root.join("workflows/where.yaml"), WORKFLOW).unwrap();
    std::fs::write(root.join("graphrt.yaml"), config).unwrap();
    let env = root.join("secrets/report.env");
    std::fs::write(&env, "GREETING=from the project\n").unwrap();
    set_mode(&env, mode);
    root
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) {}

fn run_in(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_graphrt"))
        .current_dir(cwd)
        .env_remove("GRAPHRT_ALLOW_SHARED_ENV_FILE")
        .env_remove("GREETING")
        .args(args)
        .output()
        .expect("spawn graphrt")
}

fn outputs(out: &Output) -> serde_json::Value {
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    json["outputs"].clone()
}

#[test]
fn the_project_config_is_read_from_the_workflow_folder_upwards() {
    let root = project("read", "env_file: secrets/report.env\nrun: { max_steps: 50 }\n", 0o600);
    let elsewhere = graphrt_core::private_fs::create_fresh_temp_dir("graphrt-project-cwd").unwrap();
    let workflow = root.join("workflows/where.yaml");
    let out = run_in(&elsewhere, &["run", workflow.to_str().unwrap(), "-o", "json"]);
    let found = outputs(&out);
    assert_eq!(found["greeting"], "from the project");
    // The same folders, however the platform spells them (`\\?\` on Windows, `/private` on macOS).
    let same = |given: &serde_json::Value, expected: &Path| {
        let given = std::fs::canonicalize(given.as_str().unwrap()).unwrap();
        assert_eq!(given, std::fs::canonicalize(expected).unwrap());
    };
    same(&found["workflow_dir"], &root.join("workflows"));
    same(&found["run_dir"], &elsewhere);
    // Never the verbatim form, which templates and plugins should not see.
    assert!(!found["workflow_dir"].as_str().unwrap().starts_with(r"\\?\"), "{}", found["workflow_dir"]);

    // `--no-config` reads none: the declared default is left.
    let out = run_in(&elsewhere, &["run", workflow.to_str().unwrap(), "-o", "json", "--no-config"]);
    assert_eq!(outputs(&out)["greeting"], "unset");
    // `--sys` wins over the folder the host found.
    let out = run_in(&elsewhere, &["run", workflow.to_str().unwrap(), "-o", "json", "--sys", "workflow_dir=/x"]);
    assert_eq!(outputs(&out)["workflow_dir"], "/x");

    // `inspect` names the file it read and the env file's path, never its values.
    let out = run_in(&elsewhere, &["inspect", workflow.to_str().unwrap()]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("graphrt.yaml") && text.contains("report.env"), "{text}");
    assert!(!text.contains("from the project"), "{text}");
    std::fs::remove_dir_all(&root).unwrap();
    std::fs::remove_dir_all(&elsewhere).unwrap();
}

#[test]
fn a_missing_env_file_or_an_unknown_key_stops_the_run() {
    let root = project("bad", "env_file: secrets/missing.env\n", 0o600);
    let out = run_in(&root, &["run", "workflows/where.yaml"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("missing.env"));

    std::fs::write(root.join("graphrt.yaml"), "env-file: secrets/report.env\n").unwrap();
    let out = run_in(&root, &["run", "workflows/where.yaml"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("graphrt.yaml") && stderr.contains("env-file"), "{stderr}");
    std::fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn an_env_file_other_users_can_read_is_refused() {
    let root = project("shared", "env_file: secrets/report.env\n", 0o644);
    let out = run_in(&root, &["run", "workflows/where.yaml", "-o", "json"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("chmod 600") && stderr.contains("report.env"), "{stderr}");
    assert!(!stderr.contains("from the project"), "{stderr}");

    // The flag, as for `--env-file`.
    let out = run_in(&root, &["run", "workflows/where.yaml", "-o", "json", "--allow-shared-env-file"]);
    assert_eq!(outputs(&out)["greeting"], "from the project");
    let out = run_in(&root, &["run", "workflows/where.yaml", "--env-file", "secrets/report.env", "--no-config"]);
    assert_eq!(out.status.code(), Some(2));
    std::fs::remove_dir_all(&root).unwrap();
}
