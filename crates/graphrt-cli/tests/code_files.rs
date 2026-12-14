//! A `code` node reads its source from a file next to the workflow
//! (`code: {file: ...}`): `validate` reports a missing or empty file at the
//! node's `code`, `run` runs the file's code, and a bundle carries the source.
#![cfg(feature = "code")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const MERGE: &str = r#"version: "1"
name: merge
graph:
  nodes:
    - id: start
      type: start
      variables: [{ variable: a, type: number, required: true }]
    - id: merge
      type: code
      code: { file: ../scripts/merge.js }
      variables: [{ variable: a, value_selector: [start, a] }]
      outputs: { doubled: { type: number } }
    - id: end
      type: end
      outputs: [{ variable: doubled, value_selector: [merge, doubled] }]
  edges:
    - { source: start, target: merge }
    - { source: merge, target: end }
"#;

fn folder(tag: &str) -> PathBuf {
    graphrt_core::private_fs::create_fresh_temp_dir(&format!("graphrt-code-files-{tag}")).unwrap()
}

fn graphrt(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_graphrt")).current_dir(cwd).args(args).output().expect("spawn graphrt")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_code_file_is_read_relative_to_the_workflow() {
    let dir = folder("read");
    std::fs::create_dir_all(dir.join("flows")).unwrap();
    std::fs::create_dir_all(dir.join("scripts")).unwrap();
    std::fs::write(dir.join("flows/merge.yaml"), MERGE).unwrap();

    let out = graphrt(&dir, &["validate", "flows/merge.yaml"]);
    assert_eq!(out.status.code(), Some(2));
    let said = stderr(&out);
    assert!(said.contains("cannot read code file `../scripts/merge.js`") && said.contains("merge.yaml:"), "{said}");
    let out = graphrt(&dir, &["run", "flows/merge.yaml", "-i", "a:=2"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));

    std::fs::write(dir.join("scripts/merge.js"), "\n").unwrap();
    let out = graphrt(&dir, &["validate", "flows/merge.yaml"]);
    assert!(stderr(&out).contains("code file `../scripts/merge.js` is empty"), "{}", stderr(&out));

    std::fs::write(dir.join("scripts/merge.js"), "function main({ a }) {\n  return { doubled: a * 2 };\n}\n").unwrap();
    let out = graphrt(&dir, &["validate", "flows/merge.yaml"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let out = graphrt(&dir, &["run", "flows/merge.yaml", "-i", "a:=21"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("42"), "{said}");

    // A bundle carries the source: the host has no folder to read it from.
    #[cfg(feature = "bundle")]
    {
        let bundle = dir.join("merge.grt");
        let out = graphrt(&dir, &["bundle", "build", "flows/merge.yaml", "-o", bundle.to_str().unwrap()]);
        assert!(out.status.success(), "{}", stderr(&out));
        let opened = graphrt_bundle::Bundle::open_path(&bundle, &graphrt_bundle::OpenOptions::default()).unwrap();
        let workflow = serde_json::to_string(&opened.workflow(None).unwrap()).unwrap();
        assert!(workflow.contains("doubled: a * 2") && !workflow.contains("merge.js"), "{workflow}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
