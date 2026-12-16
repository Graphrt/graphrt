//! `graphrt kb`: the real binary against a knowledge base in a SQLite file
//! (hash embedder, nothing leaves the machine). Pins what `docs/cli.md` says:
//! a file that is ingested again replaces its earlier version, `--keep-old`
//! keeps it, the document id is the path as given, and a command line mistake
//! (an unknown dataset, an unreadable file or config) exits with 2.
#![cfg(feature = "rag")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Project(PathBuf);

impl Project {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("graphrt-kb-cli-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let config = serde_json::json!({
            "embedders": { "e": { "type": "hash", "dimensions": 64 } },
            "stores": { "local": { "type": "sqlite", "path": dir.join("kb.db") } },
            "datasets": [{ "id": "handbook", "store": "local", "embedder": "e" }]
        });
        std::fs::write(dir.join("kb.json"), config.to_string()).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    fn kb(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_graphrt"))
            .arg("kb")
            .arg("--knowledge")
            .arg(self.0.join("kb.json"))
            .args(args)
            .env("HOME", &self.0)
            .output()
            .expect("run graphrt kb")
    }

    /// The `content` of every hit of a query.
    fn contents(&self, query: &str) -> Vec<String> {
        let out = self.kb(&["query", "--dataset", "handbook", "--top-k", "10", query]);
        assert!(out.status.success(), "query: {}", String::from_utf8_lossy(&out.stderr));
        let hits: serde_json::Value = serde_json::from_slice(&out.stdout).expect("query prints JSON");
        hits.as_array()
            .expect("an array of hits")
            .iter()
            .map(|hit| hit["content"].as_str().unwrap_or_default().to_owned())
            .collect()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn arg(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn ingest_again_replaces_the_earlier_version_of_a_file() {
    let project = Project::new("replace");
    let file = project.write("refund.md", "Refunds are paid within 14 days.");
    let out = project.kb(&["ingest", "--dataset", "handbook", arg(&file)]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("1 chunks stored"));

    project.write("refund.md", "Refunds are paid within 30 days.");
    let out = project.kb(&["ingest", "--dataset", "handbook", arg(&file)]);
    assert_eq!(out.status.code(), Some(0));
    let contents = project.contents("refunds");
    assert_eq!(contents.len(), 1, "{contents:?}");
    assert!(contents[0].contains("30 days"), "{contents:?}");

    // `--replace` is what the default already does, and is still accepted.
    let out = project.kb(&["ingest", "--dataset", "handbook", "--replace", arg(&file)]);
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("1 unchanged"));
}

#[test]
fn keep_old_leaves_the_earlier_version_next_to_the_new_one() {
    let project = Project::new("keep");
    let file = project.write("refund.md", "Refunds are paid within 14 days.");
    assert!(project.kb(&["ingest", "--dataset", "handbook", arg(&file)]).status.success());
    project.write("refund.md", "Refunds are paid within 30 days.");
    assert!(project.kb(&["ingest", "--dataset", "handbook", "--keep-old", arg(&file)]).status.success());
    let contents = project.contents("refunds");
    assert_eq!(contents.len(), 2, "{contents:?}");
}

#[test]
fn replace_and_keep_old_together_are_a_usage_error() {
    let project = Project::new("both");
    let file = project.write("a.md", "text");
    let out = project.kb(&["ingest", "--dataset", "handbook", "--replace", "--keep-old", arg(&file)]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn the_document_id_is_the_path_as_given_and_a_query_prints_hits_as_json() {
    let project = Project::new("ids");
    let file = project.write("ship.txt", "Shipping takes three days.");
    assert!(project.kb(&["ingest", "--dataset", "handbook", arg(&file)]).status.success());
    let out = project.kb(&["query", "--dataset", "handbook", "--top-k", "1", "shipping"]);
    assert_eq!(out.status.code(), Some(0));
    let hits: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["dataset_id"], "handbook");
    assert_eq!(hits[0]["document_id"], arg(&file));
    assert_eq!(hits[0]["content"], "Shipping takes three days.");
}

#[test]
fn mistakes_of_the_command_line_exit_with_2() {
    let project = Project::new("usage");
    let file = project.write("a.md", "text");
    for args in [
        vec!["ingest", "--dataset", "nope", arg(&file)],
        vec!["ingest", "--dataset", "handbook", "/nonexistent/a.md"],
        vec!["query", "--dataset", "nope", "x"],
        vec!["sync"],
    ] {
        let out = project.kb(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        assert!(out.stdout.is_empty() || args[0] == "query", "{args:?}");
    }
    let out = Command::new(env!("CARGO_BIN_EXE_graphrt"))
        .args(["kb", "--knowledge", "/nonexistent/kb.json", "query", "--dataset", "a", "x"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}
