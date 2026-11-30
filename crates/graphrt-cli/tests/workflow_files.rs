//! Workflows built from files next to them: a `workflow` node runs the
//! workflow file of its name in the same folder (inside an `iteration` too),
//! `graphrt validate` checks the call against the child's start variables,
//! and a prompt message reads its text from a file, which a bundle carries.
#![cfg(feature = "subagents")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const REPORT: &str = r#"version: "1"
name: report
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: stores, type: "array[string]", required: true }
        - { variable: month, type: text, required: true }
    - id: each
      type: iteration
      iterator_selector: [start, stores]
      output_selector: [line, text]
      is_parallel: true
      parallel_nums: 2
    - { id: each_start, type: iteration-start, parent: each }
    - id: line
      parent: each
      type: workflow
      workflow: store-line
      inputs:
        store: "{{#each.item#}}"
        month: "{{#start.month#}}"
    - id: end
      type: end
      outputs: [{ variable: lines, value_selector: [each, output] }]
  edges:
    - { source: start, target: each }
    - { source: each_start, target: line }
    - { source: each, target: end }
"#;

const STORE_LINE: &str = r#"version: "1"
name: store-line
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: store, type: text, required: true }
        - { variable: month, type: text, required: true }
    - id: write
      type: template-transform
      template: "{{ store }} sold well in {{ month }}"
      variables:
        - { variable: store, value_selector: [start, store] }
        - { variable: month, value_selector: [start, month] }
    - id: end
      type: end
      outputs: [{ variable: text, value_selector: [write, output] }]
  edges:
    - { source: start, target: write }
    - { source: write, target: end }
"#;

fn folder(tag: &str) -> PathBuf {
    graphrt_core::private_fs::create_fresh_temp_dir(&format!("graphrt-workflow-files-{tag}")).unwrap()
}

fn graphrt(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_graphrt")).current_dir(cwd).args(args).output().expect("spawn graphrt")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_workflow_node_runs_the_file_next_to_it_once_per_item() {
    let dir = folder("run");
    std::fs::create_dir_all(dir.join("flows")).unwrap();
    std::fs::write(dir.join("flows/report.yaml"), REPORT).unwrap();
    std::fs::write(dir.join("flows/store-line.yaml"), STORE_LINE).unwrap();
    // An unrelated file in the folder is never read.
    std::fs::write(dir.join("flows/notes.yaml"), "not: [a workflow\n").unwrap();
    let out = graphrt(
        &dir,
        &["run", "flows/report.yaml", "-o", "json", "-i", "stores:=[\"north\",\"south\"]", "-i", "month=October"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        result["outputs"]["lines"],
        serde_json::json!(["north sold well in October", "south sold well in October"])
    );

    let out = graphrt(&dir, &["validate", "flows/report.yaml"]);
    assert!(out.status.success(), "{}", stderr(&out));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn validate_checks_the_call_against_the_child() {
    let dir = folder("validate");
    std::fs::write(dir.join("report.yaml"), REPORT).unwrap();
    let out = graphrt(&dir, &["validate", "report.yaml"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("store-line.yaml"), "{}", stderr(&out));
    let out = graphrt(&dir, &["run", "report.yaml", "-i", "stores:=[]", "-i", "month=x"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("starts workflow `store-line`"), "{}", stderr(&out));

    // A child that does not take `month`.
    let child = STORE_LINE.replace("        - { variable: month, type: text, required: true }\n", "");
    std::fs::write(dir.join("store-line.yaml"), child).unwrap();
    let out = graphrt(&dir, &["validate", "report.yaml"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("no start variable `month`"), "{}", stderr(&out));
    std::fs::remove_dir_all(&dir).unwrap();
}

const WRITER: &str = r#"version: "1"
name: writer
graph:
  nodes:
    - { id: start, type: start }
    - id: write
      type: llm
      model: { provider: openai, name: gpt-test }
      prompt_template:
        - { role: system, file: ../prompts/rules.md }
        - { role: user, text: "Write it." }
    - id: end
      type: end
      outputs: [{ variable: text, value_selector: [write, text] }]
  edges:
    - { source: start, target: write }
    - { source: write, target: end }
"#;

#[cfg(feature = "llm")]
#[test]
fn a_prompt_file_is_read_relative_to_the_workflow() {
    let dir = folder("prompt");
    std::fs::create_dir_all(dir.join("flows")).unwrap();
    std::fs::create_dir_all(dir.join("prompts")).unwrap();
    std::fs::write(dir.join("flows/writer.yaml"), WRITER).unwrap();

    let out = graphrt(&dir, &["validate", "flows/writer.yaml"]);
    assert_eq!(out.status.code(), Some(2));
    let said = stderr(&out);
    assert!(said.contains("cannot read prompt file `../prompts/rules.md`") && said.contains("writer.yaml:"), "{said}");

    std::fs::write(dir.join("prompts/rules.md"), "<!-- editor note -->\n").unwrap();
    let out = graphrt(&dir, &["validate", "flows/writer.yaml"]);
    assert!(stderr(&out).contains("is empty"), "{}", stderr(&out));

    std::fs::write(dir.join("prompts/rules.md"), "<!-- editor note -->Short sentences only.\n").unwrap();
    let out = graphrt(&dir, &["validate", "flows/writer.yaml"]);
    assert!(out.status.success(), "{}", stderr(&out));
    // `inspect` reads the prompt files too.
    let out = graphrt(&dir, &["inspect", "flows/writer.yaml"]);
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("status: valid"), "{said}");

    // A bundle carries the text: the host has no folder to read it from.
    #[cfg(feature = "bundle")]
    {
        let bundle = dir.join("writer.grt");
        let out = graphrt(&dir, &["bundle", "build", "flows/writer.yaml", "-o", bundle.to_str().unwrap()]);
        assert!(out.status.success(), "{}", stderr(&out));
        let opened = graphrt_bundle::Bundle::open_path(&bundle, &graphrt_bundle::OpenOptions::default()).unwrap();
        let workflow = serde_json::to_string(&opened.workflow(None).unwrap()).unwrap();
        assert!(workflow.contains("Short sentences only.") && !workflow.contains("rules.md"), "{workflow}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
