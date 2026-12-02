//! Files in node configs and node outputs (`permissions.files` in the manifest).
//!
//! With `files: [read]` the host sends every file value in a node's config
//! with its bytes: a read only `path` for process plugins, `data_base64` for
//! the others. [`read_file`] reads either. With `files: [write]` a node
//! returns [`file_out_path`] (a file written to [`crate::RunRequest::output_dir`])
//! or [`file_out_bytes`] in its outputs, and the host stores the file and puts
//! a file value in its place.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::PluginError;

/// Feature the host lists in `initialize` when `node.run` carries file bytes
/// and keeps returned files.
pub const NODE_FILES_FEATURE: &str = "node_files";
/// Key of a file a node returns: `{"$file_out": {...}}`.
pub const FILE_OUT_KEY: &str = "$file_out";

/// The bytes of a file value in a node's config.
///
/// @throws PluginError (`invalid_input`) - Not a file value, a file sent
/// without its bytes (the manifest lacks `files: [read]`), or invalid base64.
/// (`file_unreadable`) - The path cannot be read.
pub async fn read_file(value: &Value) -> Result<Vec<u8>, PluginError> {
    let file = value
        .as_object()
        .filter(|map| map.get("$file") == Some(&Value::Bool(true)))
        .ok_or_else(|| PluginError::invalid_input("expected a file value"))?;
    if let Some(path) = file.get("path").and_then(Value::as_str) {
        return tokio::fs::read(path)
            .await
            .map_err(|e| PluginError::new("file_unreadable", format!("cannot read `{path}`: {e}")));
    }
    if let Some(data) = file.get("data_base64").and_then(Value::as_str) {
        return base64_decode(data)
            .ok_or_else(|| PluginError::invalid_input("the file's `data_base64` is not valid base64"));
    }
    let name = file.get("name").and_then(Value::as_str).unwrap_or_default();
    Err(PluginError::invalid_input(format!(
        "the host sent file `{name}` without its bytes: add `files: [read]` to `permissions` in the manifest \
         (graphrt 0.11 or later)"
    )))
}

/// A returned file the plugin wrote at `path` (inside the request's
/// [`crate::RunRequest::output_dir`]). `name` and `mime` are optional.
pub fn file_out_path(path: impl AsRef<Path>, name: Option<&str>, mime: Option<&str>) -> Value {
    let mut spec = Map::new();
    spec.insert("path".into(), Value::String(path.as_ref().to_string_lossy().into_owned()));
    file_out(spec, name, mime)
}

/// A returned file given as bytes (any plugin, bounded by the message size).
pub fn file_out_bytes(bytes: &[u8], name: Option<&str>, mime: Option<&str>) -> Value {
    let mut spec = Map::new();
    spec.insert("data_base64".into(), Value::String(base64_encode(bytes)));
    file_out(spec, name, mime)
}

fn file_out(mut spec: Map<String, Value>, name: Option<&str>, mime: Option<&str>) -> Value {
    if let Some(name) = name {
        spec.insert("name".into(), Value::String(name.to_owned()));
    }
    if let Some(mime) = mime {
        spec.insert("mime".into(), Value::String(mime.to_owned()));
    }
    json!({ FILE_OUT_KEY: spec })
}

/// Path in `output_dir` for a file named `name` (its last component).
pub(crate) fn output_path(output_dir: Option<&str>, name: &str) -> Result<PathBuf, PluginError> {
    let dir = output_dir.ok_or_else(|| {
        PluginError::new(
            "invalid_config",
            "the host gave this request no output directory: add `files: [write]` to `permissions` in the \
             manifest (process plugins only, others return `file_out_bytes`)",
        )
    })?;
    let last = name.rsplit(['/', '\\']).next().filter(|last| !last.is_empty() && *last != "..");
    Ok(Path::new(dir).join(last.unwrap_or("file")))
}

const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk.first().copied().unwrap_or(0),
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                let index = usize::try_from((n >> (18 - 6 * i)) & 63).unwrap_or(0);
                out.push(char::from(TABLE.get(index).copied().unwrap_or(b'A')));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let (mut buffer, mut bits, mut padding) = (0u32, 0u32, false);
    for c in input.bytes() {
        if c == b'=' {
            padding = true;
            continue;
        }
        if padding {
            return None;
        }
        let value = u32::try_from(TABLE.iter().position(|&t| t == c)?).ok()?;
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((buffer >> bits) & 0xff).ok()?);
        }
    }
    if bits >= 6 {
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn base64_roundtrip() {
        for text in ["", "a", "ab", "abc", "hello world"] {
            assert_eq!(base64_decode(&base64_encode(text.as_bytes())).unwrap(), text.as_bytes());
        }
        assert_eq!(base64_encode(b"hi"), "aGk=");
        assert_eq!(base64_decode("aGk=aGk="), None);
        assert_eq!(base64_decode("a"), None);
    }

    #[test]
    fn file_outs_name_one_source() {
        assert_eq!(
            file_out_path("/tmp/x/out/cut.png", None, Some("image/png")),
            json!({"$file_out": {"path": "/tmp/x/out/cut.png", "mime": "image/png"}})
        );
        assert_eq!(
            file_out_bytes(b"hi", Some("a.txt"), None),
            json!({"$file_out": {"data_base64": "aGk=", "name": "a.txt"}})
        );
        assert_eq!(output_path(Some("/o"), "../../etc/x.png").unwrap(), Path::new("/o").join("x.png"));
        assert_eq!(output_path(Some("/o"), "..").unwrap(), Path::new("/o").join("file"));
        assert_eq!(output_path(None, "x").unwrap_err().kind, "invalid_config");
    }

    #[tokio::test]
    async fn reads_paths_and_inline_bytes() {
        let dir = std::env::temp_dir().join(format!("graphrt-sdk-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("doc.txt");
        std::fs::write(&path, b"hello").unwrap();
        let by_path = json!({"$file": true, "name": "doc.txt", "path": path.to_string_lossy()});
        assert_eq!(read_file(&by_path).await.unwrap(), b"hello");
        let inline = json!({"$file": true, "name": "doc.txt", "data_base64": "aGk="});
        assert_eq!(read_file(&inline).await.unwrap(), b"hi");
        let bare = json!({"$file": true, "name": "doc.txt", "reference": "workspace:doc.txt"});
        assert!(read_file(&bare).await.unwrap_err().message.contains("files: [read]"));
        assert_eq!(read_file(&json!({"path": "x"})).await.unwrap_err().kind, "invalid_input");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
