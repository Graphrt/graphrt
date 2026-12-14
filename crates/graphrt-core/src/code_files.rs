//! Code read from a file: the `code` of a `code` node may name a `file`
//! instead of holding the source, so longer logic lives in a `.js` or `.py`
//! file with editor support, a linter and its own unit tests.
//!
//! ```yaml
//! - id: merge
//!   type: code
//!   code_language: javascript
//!   code: { file: ../scripts/merge.js }   # relative to the workflow file
//! ```
//!
//! The file is read when the workflow is loaded ([`inline`]), and its text
//! becomes the node's `code`, so validation, the graph fingerprint (a paused
//! run is not resumed against a changed file) and a bundle all hold the
//! source, as for prompt files ([`crate::prompt_files`]). A missing or empty
//! file is an error. Only a host that loads the workflow from a file can read
//! code files: a document given as text with a `file` is an error.

use crate::prompt_files::{ReadFile, node_configs_mut};
use crate::validate::Diagnostic;

/// The node kind whose `code` may name a file.
const CODE_KIND: &str = "code";

/// Replace the `code: {file}` of every `code` node of `raw` (a workflow
/// document, as decoded from YAML or JSON) by the file's text, read with
/// `read`. Returns what is wrong, located at the `code` keys; a `code` that
/// cannot be read is left as it is.
pub fn inline(raw: &mut serde_json::Value, read: Option<ReadFile<'_>>) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    for (path, config) in node_configs_mut(raw) {
        if config.get("type").and_then(serde_json::Value::as_str) != Some(CODE_KIND) {
            continue;
        }
        // Source written in the document stays as it is.
        let Some(code) = config.get_mut("code").filter(|code| code.is_object()) else { continue };
        if let Err(problem) = read_code_file(code, read) {
            found.push(Diagnostic::error("code-file", path.key("code").key(&problem.key), problem.message));
        }
    }
    found
}

/// Why a `code: {file}` was not read, and the key of `code` it is about.
struct Problem {
    key: String,
    message: String,
}

impl Problem {
    fn at_file(message: String) -> Self {
        Self { key: "file".to_owned(), message }
    }
}

/// Replace `code` (an object) by the text of its `file`.
fn read_code_file(code: &mut serde_json::Value, read: Option<ReadFile<'_>>) -> Result<(), Problem> {
    let Some(fields) = code.as_object() else { return Ok(()) };
    if let Some(other) = fields.keys().find(|key| key.as_str() != "file") {
        return Err(Problem {
            key: other.clone(),
            message: format!("unknown key `{other}`: `code` is the source as text, or `{{file: <path>}}`"),
        });
    }
    let Some(file) = fields.get("file").and_then(serde_json::Value::as_str).map(str::to_owned) else {
        let message = match fields.get("file") {
            Some(_) => "`file` is the path of a source file, relative to the workflow",
            None => "`code` is the source as text, or `{file: <path>}`",
        };
        return Err(Problem::at_file(message.to_owned()));
    };
    let Some(read) = read else {
        return Err(Problem::at_file(format!(
            "code file `{file}`: code files are read when the workflow is loaded from a file"
        )));
    };
    let text = read(&file).map_err(|why| Problem::at_file(format!("cannot read code file `{file}`: {why}")))?;
    if text.trim().is_empty() {
        return Err(Problem::at_file(format!("code file `{file}` is empty")));
    }
    *code = serde_json::Value::String(text);
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use serde_json::json;

    fn files(name: &str) -> Result<String, String> {
        match name {
            "../merge.js" => Ok("function main({a}) { return { a }; }\n".into()),
            "blank.py" => Ok("  \n".into()),
            _ => Err("No such file or directory".into()),
        }
    }

    fn doc(code: serde_json::Value) -> serde_json::Value {
        json!({"graph": {"nodes": [{"id": "merge", "type": "code", "code": code}]}})
    }

    #[test]
    fn a_file_becomes_the_code() {
        let mut raw = doc(json!({"file": "../merge.js"}));
        assert!(inline(&mut raw, Some(&files)).is_empty());
        assert_eq!(raw["graph"]["nodes"][0]["code"], "function main({a}) { return { a }; }\n");
        // A node under `data` is read too.
        let mut raw = json!({"graph": {"nodes": [{"id": "m", "type": "custom",
            "data": {"type": "code", "code": {"file": "../merge.js"}}}]}});
        assert!(inline(&mut raw, Some(&files)).is_empty());
        assert!(raw["graph"]["nodes"][0]["data"]["code"].as_str().unwrap().starts_with("function main"));
    }

    #[test]
    fn source_written_in_the_document_and_other_kinds_are_left_alone() {
        let mut raw = doc(json!("function main() { return {}; }"));
        let before = raw.clone();
        assert!(inline(&mut raw, None).is_empty());
        assert_eq!(raw, before);
        let mut raw = json!({"graph": {"nodes": [{"id": "x", "type": "my-plugin", "code": {"file": "gone.js"}}]}});
        let before = raw.clone();
        assert!(inline(&mut raw, Some(&files)).is_empty());
        assert_eq!(raw, before);
    }

    #[test]
    fn a_missing_empty_or_malformed_file_is_an_error() {
        for (code, path, said) in [
            (json!({"file": "gone.js"}), "graph.nodes[0].code.file", "cannot read code file `gone.js`"),
            (json!({"file": "blank.py"}), "graph.nodes[0].code.file", "is empty"),
            (json!({"file": 3}), "graph.nodes[0].code.file", "path of a source file"),
            (json!({}), "graph.nodes[0].code.file", "source as text"),
            (json!({"file": "../merge.js", "lang": "js"}), "graph.nodes[0].code.lang", "unknown key `lang`"),
        ] {
            let mut raw = doc(code.clone());
            let found = inline(&mut raw, Some(&files));
            assert_eq!(found.len(), 1, "{code}");
            assert_eq!(found[0].code, "code-file");
            assert_eq!(found[0].path.to_string(), path, "{code}");
            assert!(found[0].message.contains(said), "{code}: {}", found[0].message);
            assert_eq!(raw, doc(code), "a code that cannot be read is left as it is");
        }
    }

    #[test]
    fn a_document_without_a_folder_cannot_read_files() {
        let mut raw = doc(json!({"file": "../merge.js"}));
        let found = inline(&mut raw, None);
        assert!(found[0].message.contains("loaded from a file"), "{}", found[0].message);
    }
}
