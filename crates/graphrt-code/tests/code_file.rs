//! `code: {file}` read when a workflow is validated (`graphrt_core::code_files`):
//! the compiled graph runs the file's source and its fingerprint covers it, so a
//! paused run is not resumed against a changed file.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use graphrt_core::Registry;
use graphrt_core::validate::validate_text_with;

// JSON: this crate's tests build `graphrt-core` without YAML.
const DOC: &str = r#"{"graph": {
  "nodes": [
    {"id": "start", "type": "start"},
    {"id": "merge", "type": "code",
     "code": {"file": "merge.js"}},
    {"id": "end", "type": "end", "outputs": [{"variable": "n", "value_selector": ["merge", "n"]}]}
  ],
  "edges": [{"source": "start", "target": "merge"}, {"source": "merge", "target": "end"}]
}}"#;

fn registry() -> Registry {
    let mut registry = Registry::with_builtins();
    graphrt_code::register(&mut registry);
    registry
}

fn fingerprint_with(source: &'static str) -> String {
    let read = move |file: &str| match file {
        "merge.js" => Ok(source.to_owned()),
        _ => Err("No such file or directory".to_owned()),
    };
    let validation = validate_text_with(DOC, &registry(), Some(&read));
    assert!(validation.diagnostics.is_empty(), "{:?}", validation.diagnostics);
    validation.graph.expect("valid document builds").fingerprint().to_owned()
}

#[test]
fn the_fingerprint_covers_the_code_file() {
    let one = fingerprint_with("function main() { return { n: 1 }; }");
    assert_eq!(one, fingerprint_with("function main() { return { n: 1 }; }"));
    assert_ne!(one, fingerprint_with("function main() { return { n: 2 }; }"));
}

#[test]
fn a_missing_file_is_reported_at_the_code_and_a_text_document_cannot_name_one() {
    let read = |_: &str| Err("No such file or directory".to_owned());
    let validation = validate_text_with(DOC, &registry(), Some(&read));
    let diagnostic = validation.diagnostics.first().expect("a finding");
    assert_eq!(diagnostic.code, "code-file");
    assert_eq!(diagnostic.path.to_string(), "graph.nodes[1].code.file");
    assert!(validation.graph.is_none());

    let validation = graphrt_core::validate::validate_text(DOC, &registry());
    assert!(
        validation.diagnostics.iter().any(|d| d.message.contains("loaded from a file")),
        "{:?}",
        validation.diagnostics
    );
}

#[test]
fn a_node_built_without_reading_the_file_says_why() {
    let doc =
        graphrt_core::dsl::NodeDoc::new("merge", graphrt_code::KIND, serde_json::json!({"code": {"file": "merge.js"}}));
    let error = graphrt_code::CodeNode::from_doc(&doc).unwrap_err();
    assert!(error.to_string().contains("code file `merge.js`"), "{error}");
    let doc = graphrt_core::dsl::NodeDoc::new("merge", graphrt_code::KIND, serde_json::json!({"code": 3}));
    let error = graphrt_code::CodeNode::from_doc(&doc).unwrap_err();
    assert!(error.to_string().contains("source as text"), "{error}");
}
