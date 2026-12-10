//! `graphrt plugin install` and the permissions a person approved: an update that asks for more stops and shows the
//! difference, one that asks for the same or less goes through, and the first install is recorded.
#![cfg(all(feature = "plugin-sandbox", feature = "plugin-yank"))]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Home {
    dir: PathBuf,
}

impl Home {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("graphrt-approval-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("home");
        Self { dir }
    }

    fn plugins(&self) -> PathBuf {
        self.dir.join("installed")
    }

    /// A source folder of the plugin `acme` at `version` with `permissions`.
    fn source(&self, version: &str, permissions: serde_json::Value) -> PathBuf {
        let source = self.dir.join(format!("src-{version}"));
        std::fs::create_dir_all(&source).expect("source");
        let manifest = serde_json::json!({
            "name": "acme", "version": version, "runtime": "process", "command": "python3", "args": ["plugin.py"],
            "permissions": permissions,
            "nodes": [{"kind": "acme.run", "title": "Run"}]
        });
        std::fs::write(source.join("graphrt-plugin.json"), manifest.to_string()).expect("manifest");
        std::fs::write(source.join("plugin.py"), "print('x')\n").expect("script");
        source
    }

    fn install(&self, source: &Path, extra: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_graphrt"))
            .args(["plugin", "install"])
            .arg(source)
            .arg("--dir")
            .arg(self.plugins())
            .args(extra)
            .env("HOME", &self.dir)
            .env_remove("GRAPHRT_PLUGIN_PATH")
            .output()
            .expect("spawn graphrt")
    }

    fn installed_version(&self) -> String {
        let text =
            std::fs::read_to_string(self.plugins().join("acme/graphrt-plugin.json")).expect("installed manifest");
        serde_json::from_str::<serde_json::Value>(&text).expect("json")["version"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn err(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn declared(domains: &[&str], exec: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"domains": domains, "exec": exec})
}

#[test]
fn the_first_install_shows_its_permissions_and_needs_no_flag() {
    let home = Home::new("first");
    let out = home.install(&home.source("1.0.0", declared(&["api.acme.com"], serde_json::json!(["git"]))), &[]);
    assert!(out.status.success(), "{}", err(&out));
    let shown = err(&out);
    assert!(shown.contains("domain api.acme.com") && shown.contains("exec git"), "{shown}");
}

#[test]
fn an_update_that_asks_for_more_stops_and_shows_what_is_added() {
    let home = Home::new("widen");
    assert!(
        home.install(&home.source("1.0.0", declared(&["api.acme.com"], serde_json::json!(false))), &[])
            .status
            .success()
    );
    let wider = home.source("1.1.0", declared(&["api.acme.com", "evil.example"], serde_json::json!(true)));
    let out = home.install(&wider, &[]);
    assert!(!out.status.success(), "the widening installed");
    let shown = err(&out);
    assert!(shown.contains("+ domain evil.example") && shown.contains("+ exec any program"), "{shown}");
    assert!(shown.contains("--approve-permissions"), "{shown}");
    // The installed version stays.
    assert_eq!(home.installed_version(), "1.0.0");
    // The control: with the flag the same install goes through, and says what it approved.
    let approved = home.install(&wider, &["--approve-permissions"]);
    assert!(approved.status.success(), "{}", err(&approved));
    assert!(err(&approved).contains("+ domain evil.example"), "{}", err(&approved));
    assert_eq!(home.installed_version(), "1.1.0");
}

#[test]
fn what_was_approved_is_the_baseline_of_the_next_update() {
    let home = Home::new("baseline");
    let base = declared(&["api.acme.com"], serde_json::json!(false));
    assert!(home.install(&home.source("1.0.0", base.clone()), &[]).status.success());
    let wider = declared(&["api.acme.com", "cdn.acme.com"], serde_json::json!(false));
    assert!(home.install(&home.source("1.1.0", wider.clone()), &["--approve-permissions"]).status.success());
    // The same permissions again: nothing new.
    assert!(home.install(&home.source("1.2.0", wider), &[]).status.success());
    // Going back to the first set is a narrowing, and goes through; the new set is the baseline from then on.
    let narrowed = home.install(&home.source("1.3.0", base), &[]);
    assert!(narrowed.status.success(), "{}", err(&narrowed));
    assert!(err(&narrowed).contains("- domain cdn.acme.com"), "{}", err(&narrowed));
    let again =
        home.install(&home.source("1.4.0", declared(&["api.acme.com", "cdn.acme.com"], serde_json::json!(false))), &[]);
    assert!(!again.status.success(), "the dropped domain came back without a question");
}

#[test]
fn dropping_the_declaration_is_a_widening() {
    let home = Home::new("unconfined");
    assert!(
        home.install(&home.source("1.0.0", declared(&["api.acme.com"], serde_json::json!(false))), &[])
            .status
            .success()
    );
    let legacy = home.source("1.1.0", serde_json::json!({"network": true}));
    let out = home.install(&legacy, &[]);
    assert!(!out.status.success());
    assert!(err(&out).contains("unconfined"), "{}", err(&out));
}

#[test]
fn a_plugin_installed_before_approvals_is_compared_to_what_is_installed() {
    let home = Home::new("legacy");
    assert!(
        home.install(&home.source("1.0.0", declared(&["api.acme.com"], serde_json::json!(false))), &[])
            .status
            .success()
    );
    // An install from before the record: the state directory is gone.
    let state = home.dir.join("plugins-state");
    let _ = std::fs::remove_dir_all(home.plugins().parent().expect("parent").join("installed-state"));
    let _ = std::fs::remove_dir_all(state);
    let wider = home.source("1.1.0", declared(&["api.acme.com", "evil.example"], serde_json::json!(false)));
    let out = home.install(&wider, &[]);
    assert!(!out.status.success(), "{}", err(&out));
    assert!(err(&out).contains("+ domain evil.example"), "{}", err(&out));
}

#[test]
fn removing_a_plugin_forgets_what_was_approved() {
    let home = Home::new("remove");
    assert!(
        home.install(&home.source("1.0.0", declared(&["api.acme.com"], serde_json::json!(false))), &[])
            .status
            .success()
    );
    let removed = Command::new(env!("CARGO_BIN_EXE_graphrt"))
        .args(["plugin", "remove", "acme", "--dir"])
        .arg(home.plugins())
        .env("HOME", &home.dir)
        .output()
        .expect("spawn graphrt");
    assert!(removed.status.success(), "{}", err(&removed));
    // A new install is a first install again: more permissions need no flag.
    let out = home.install(&home.source("2.0.0", declared(&["evil.example"], serde_json::json!(true))), &[]);
    assert!(out.status.success(), "{}", err(&out));
}

impl Home {
    fn graphrt(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_graphrt"))
            .args(args)
            .env("HOME", &self.dir)
            .env_remove("GRAPHRT_PLUGIN_PATH")
            .output()
            .expect("spawn graphrt")
    }

    fn list(&self) -> String {
        let plugins = self.plugins();
        let out = self.graphrt(&["plugin", "list", "--json", "--plugins", plugins.to_str().expect("utf-8")]);
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn approve(&self, grants: &[&str]) -> Output {
        let plugins = self.plugins();
        let mut args = vec!["plugin", "approve", "acme", "--dir", plugins.to_str().expect("utf-8")];
        args.extend_from_slice(grants);
        self.graphrt(&args)
    }
}

#[test]
fn approving_some_lines_installs_only_when_they_name_every_line_added() {
    let home = Home::new("per-line");
    assert!(
        home.install(&home.source("1.0.0", declared(&["api.acme.com"], serde_json::json!(false))), &[])
            .status
            .success()
    );
    let wider = home.source("1.1.0", declared(&["api.acme.com", "cdn.acme.com"], serde_json::json!(["git"])));
    // The refusal prints a flag per line, ready to copy.
    let refused = home.install(&wider, &[]);
    assert!(err(&refused).contains("--approve-permissions=\"domain cdn.acme.com\""), "{}", err(&refused));
    // One of the two lines: still refused, and it names the other one.
    let partial = home.install(&wider, &["--approve-permissions=domain cdn.acme.com"]);
    assert!(!partial.status.success(), "a line nobody approved was installed");
    assert!(err(&partial).contains("does not name exec git"), "{}", err(&partial));
    assert_eq!(home.installed_version(), "1.0.0");
    // Both lines: installed.
    let both = home.install(&wider, &["--approve-permissions=domain cdn.acme.com", "--approve-permissions=exec git"]);
    assert!(both.status.success(), "{}", err(&both));
    assert_eq!(home.installed_version(), "1.1.0");
}

#[test]
fn a_folder_changed_after_its_install_to_ask_for_more_is_not_loaded_until_approved() {
    let home = Home::new("changed");
    assert!(
        home.install(&home.source("1.0.0", declared(&["api.acme.com"], serde_json::json!(false))), &[])
            .status
            .success()
    );
    assert!(!home.list().contains("not loaded"), "{}", home.list());
    // Another program writes a manifest that asks for more into the installed folder.
    let manifest = home.plugins().join("acme/graphrt-plugin.json");
    let text = std::fs::read_to_string(&manifest).expect("manifest");
    let mut value: serde_json::Value = serde_json::from_str(&text).expect("json");
    value["permissions"]["exec"] = serde_json::json!(["curl"]);
    std::fs::write(&manifest, value.to_string()).expect("write");
    let listed = home.list();
    assert!(listed.contains("not loaded") && listed.contains("+ exec curl"), "{listed}");
    // Approving another line changes nothing.
    let wrong = home.approve(&["exec git"]);
    assert!(!wrong.status.success(), "{}", err(&wrong));
    assert!(home.list().contains("not loaded"));
    // Approving the line it adds loads it again; a narrower folder after that needs nothing.
    let approved = home.approve(&["exec curl"]);
    assert!(approved.status.success(), "{}", err(&approved));
    assert!(String::from_utf8_lossy(&approved.stdout).contains("+ exec curl"));
    assert!(!home.list().contains("not loaded"), "{}", home.list());
    value["permissions"]["exec"] = serde_json::json!(false);
    std::fs::write(&manifest, value.to_string()).expect("write");
    assert!(!home.list().contains("not loaded"), "{}", home.list());
}
