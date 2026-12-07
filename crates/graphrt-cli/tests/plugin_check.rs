//! `graphrt plugin check` through the binary: the report on stdout and the exit code.
#![cfg(feature = "plugin-check")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const MANIFEST: &str = r#"{"name": "acme-crm", "version": "1.2.0", "description": "Acme", "runtime": "process", "command": "node", "args": ["plugin.mjs"], "permissions": {"network": false, "secrets": false, "env": []}, "nodes": [{"kind": "acme-crm.ping", "title": "Ping"}]}"#;

fn plugin(label: &str, source: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-check-cli-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("graphrt-plugin.json"), MANIFEST).unwrap();
    std::fs::write(dir.join("plugin.mjs"), source).unwrap();
    dir
}

fn check(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_graphrt")).args(["plugin", "check"]).arg(dir).args(args).output().unwrap()
}

#[test]
fn a_clean_plugin_exits_zero() {
    let dir = plugin("clean", "export const run = () => 1;\n");
    let output = check(&dir, &[]);
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("acme-crm 1.2.0: CLEAN"), "{text}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_rejected_plugin_prints_its_findings_and_exits_one() {
    let key = format!("{}{}", "sk_live", "_51HxQ7zRk2mVn8Lp4Tc9WjD3sYb6");
    let dir = plugin("reject", &format!("export const key = '{key}';\n"));
    let output = check(&dir, &["--format", "json"]);
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["verdict"], "reject");
    assert_eq!(report["findings"][0]["code"], "secret.stripe");
    assert_eq!(report["findings"][0]["file"], "plugin.mjs");
    assert!(!String::from_utf8_lossy(&output.stdout).contains(&key));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn review_is_zero_and_strict_makes_it_one() {
    let dir = plugin("review", "export const run = (i) => eval(i.code);\n");
    assert_eq!(check(&dir, &[]).status.code(), Some(0));
    assert_eq!(check(&dir, &["--strict"]).status.code(), Some(1));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_unreadable_target_exits_two_with_a_message() {
    let output =
        Command::new(env!("CARGO_BIN_EXE_graphrt")).args(["plugin", "check", "/nonexistent/acme"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("/nonexistent/acme"));
}
