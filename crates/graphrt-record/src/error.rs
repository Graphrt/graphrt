//! Errors of recording and replaying.

/// A recording could not be read, written or matched.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RecordError {
    /// A file could not be read or written.
    #[error("{0}")]
    Io(String),
    /// The file is not a recording this program reads.
    #[error("invalid recording {0}")]
    Invalid(String),
    /// The configuration is wrong (a mode that needs something that is missing).
    #[error("{0}")]
    Config(String),
    /// A replayed run asked for a call the recording does not have. The text
    /// names the node and what differs.
    #[error("{0}")]
    Miss(String),
}
