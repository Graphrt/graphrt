//! The recording file format (version 1).
//!
//! A recording is a JSON Lines file: the first line is the [`Header`], every
//! other line is one [`Entry`], a call that left the run. Lines are only ever
//! appended, so a recording survives a run that is killed, diffs well in a
//! pull request and can be read with `jq` or any JSON library.
//!
//! ```text
//! {"graphrt_recording":1,"created_by":"graphrt 0.12.1"}
//! {"seq":1,"kind":"model","node":"agent","target":"openai","input":{...ChatRequest...},"output":{"deltas":[...]}}
//! {"seq":2,"kind":"tool","node":"agent","target":"search/web","input":{"arguments":{...}},"output":{"text":"...","is_error":false}}
//! ```

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::RecordError;

/// The version of the format this crate reads and writes.
pub const FORMAT_VERSION: u32 = 1;

/// The first line of a recording.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    /// The format version.
    pub graphrt_recording: u32,
    /// Which program wrote the file, for people.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
}

impl Header {
    /// A header of the current version.
    pub fn new(created_by: Option<String>) -> Self {
        Self { graphrt_recording: FORMAT_VERSION, created_by }
    }
}

/// What kind of call an [`Entry`] records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A model call. `target` is the provider (the model is `input.model`),
    /// `input` the request (`graphrt_llm::ChatRequest`), `output` is
    /// `{"deltas": [...]}`.
    Model,
    /// A tool call. `target` is `provider/tool`, `input` is `{"arguments": ...}`,
    /// `output` is `{"text", "data", "is_error", "images", "cost_micros"}`.
    Tool,
    /// The tools a provider offers. `target` is the provider, `output` is
    /// `{"tools": [ToolSpec...]}`.
    Tools,
    /// A node that calls out on its own: an HTTP request or a plugin node.
    /// `target` is the node type, `input` is `{"type", "config", "inputs"}`,
    /// `output` is `{"outputs", "branch", "writes", "usage", "metadata"}`, or
    /// `error` is `{"kind", "message", "retryable", "retry_after_ms"}`.
    Node,
    /// An embedding call. `target` is the embedder (its name in the knowledge
    /// config, or the `--memory-embedder` spec), `input` is `{"model", "texts"}`
    /// or `{"model", "text"}` for a search query, `output` is `{"vectors", "tokens"}`.
    Embedding,
}

impl Kind {
    /// The name used in the file and in messages.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Tool => "tool",
            Self::Tools => "tools",
            Self::Node => "node",
            Self::Embedding => "embedding",
        }
    }
}

/// One recorded call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Position in the file, from 1. May be left out of a recording written by hand.
    #[serde(default)]
    pub seq: u64,
    pub kind: Kind,
    /// The node of the workflow that made the call, when it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// What was called (see [`Kind`]).
    pub target: String,
    /// The call as made, with credentials removed.
    pub input: Value,
    /// What came back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Value>,
    /// How a node call failed, instead of `output`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
    /// How long the call took when it was made for real, in milliseconds. A
    /// replay does not compare it. Absent in recordings written by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
}

/// A recording read from a file.
#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    pub header: Header,
    pub entries: Vec<Entry>,
}

impl Recording {
    /// Read the recording at `path`.
    ///
    /// @throws RecordError - the file is missing, is not a recording or has a version this crate does not read.
    pub fn load(path: &Path) -> Result<Self, RecordError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| RecordError::Io(format!("cannot read recording `{}`: {e}", path.display())))?;
        Self::parse(&text).map_err(|e| RecordError::Invalid(format!("`{}`: {e}", path.display())))
    }

    /// Read a recording from its text.
    ///
    /// @throws RecordError - the text is not a recording or has an unknown version.
    pub fn parse(text: &str) -> Result<Self, RecordError> {
        let mut lines = text.lines().enumerate().filter(|(_, line)| !line.trim().is_empty());
        let Some((_, first)) = lines.next() else {
            return Err(RecordError::Invalid("the file is empty (a recording starts with a header line)".into()));
        };
        let header: Header = serde_json::from_str(first).map_err(|_| {
            RecordError::Invalid("line 1 is not a recording header (`{\"graphrt_recording\": 1}`)".into())
        })?;
        if header.graphrt_recording != FORMAT_VERSION {
            return Err(RecordError::Invalid(format!(
                "recording format version {} is not supported (this program reads version {FORMAT_VERSION})",
                header.graphrt_recording
            )));
        }
        let mut entries = Vec::new();
        for (index, line) in lines {
            let entry: Entry =
                serde_json::from_str(line).map_err(|e| RecordError::Invalid(format!("line {}: {e}", index + 1)))?;
            entries.push(entry);
        }
        Ok(Self { header, entries })
    }

    /// The entries of one kind, in file order.
    pub fn of_kind(&self, kind: Kind) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(move |entry| entry.kind == kind)
    }
}

/// Milliseconds since `started`, for the `ms` of an entry.
pub(crate) fn millis(started: std::time::Instant) -> Option<u64> {
    u64::try_from(started.elapsed().as_millis()).ok()
}

/// The text of one entry as it is written: a single line with a newline.
pub(crate) fn line_of<T: Serialize>(value: &T) -> Result<String, RecordError> {
    let mut line =
        serde_json::to_string(value).map_err(|e| RecordError::Invalid(format!("cannot encode entry: {e}")))?;
    line.push('\n');
    Ok(line)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn a_recording_round_trips_and_rejects_foreign_files() {
        let entry = Entry {
            seq: 1,
            kind: Kind::Tool,
            node: Some("agent".into()),
            target: "search/web".into(),
            input: json!({"arguments": {"q": "x"}}),
            output: Some(json!({"text": "r"})),
            error: None,
            ms: None,
        };
        let text = format!("{}{}", line_of(&Header::new(None)).unwrap(), line_of(&entry).unwrap());
        let recording = Recording::parse(&text).unwrap();
        assert_eq!(recording.entries, [entry]);
        assert_eq!(recording.of_kind(Kind::Tool).count(), 1);
        assert!(Recording::parse("").is_err());
        assert!(Recording::parse("{\"seq\":1}\n").unwrap_err().to_string().contains("header"));
        let future = "{\"graphrt_recording\":2}\n";
        assert!(Recording::parse(future).unwrap_err().to_string().contains("version 2"));
        let broken = format!("{}not json\n", line_of(&Header::new(None)).unwrap());
        assert!(Recording::parse(&broken).unwrap_err().to_string().contains("line 2"));
    }
}
