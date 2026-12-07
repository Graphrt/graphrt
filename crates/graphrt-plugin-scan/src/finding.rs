//! Findings: what a rule found, with a stable code, a class and where.

use serde::{Deserialize, Serialize};

/// How a finding changes the outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// Noted for the reader, never holds a submission back.
    Info,
    /// A human decides.
    Review,
    /// Rejected: no human may merge it.
    Block,
}

impl Class {
    /// The lower case name used in reports.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Review => "review",
            Self::Block => "block",
        }
    }
}

/// One thing a rule found. `code` is stable: publishers, waivers and documentation refer to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// Stable rule code such as `archive.path_escape` or `code.download_exec`.
    pub code: String,
    /// What the finding does to the verdict.
    pub class: Class,
    /// The archive path, relative to the plugin directory, when the finding belongs to a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The 1 based line, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// A sentence the publisher can act on.
    pub message: String,
}

impl Finding {
    /// A finding without a location.
    #[must_use]
    pub fn new(code: &str, class: Class, message: impl Into<String>) -> Self {
        Self { code: code.to_owned(), class, file: None, line: None, message: message.into() }
    }

    /// The same finding located at a file.
    #[must_use]
    pub fn at(mut self, file: &str, line: Option<u32>) -> Self {
        self.file = Some(file.to_owned());
        self.line = line;
        self
    }
}
