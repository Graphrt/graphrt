//! Record the outgoing calls of a run to one file, and replay them offline.
//!
//! A run talks to models, tools, plugins and HTTP services. [`Session`] keeps
//! those calls, with their inputs and outputs and without credentials, in one
//! JSON Lines file ([`format`]). A replay serves the calls from that file: the
//! same answers, no network, no cost. A call the file does not have fails with
//! the node and the difference, or, in `auto` mode, is made for real and added.
//!
//! The wrappers are installed on the services of a run:
//!
//! * [`instrument_registry`] on the node registry (HTTP and plugin nodes, and
//!   which node a call belongs to),
//! * [`instrument_tools`] on the tool providers (agents, `tool` nodes),
//! * `instrument_models` on the model providers (feature `llm`),
//! * `instrument_embedder` on the embedders of a knowledge base or of memory (feature `rag`).
//!
//! `graphrt run --record FILE` and `--replay FILE` do this for you. See
//! `docs/recording.md` for the format and for programs that read recordings.

pub mod error;
pub mod format;
pub mod inspect;
pub mod node;
pub mod rules;
pub mod scope;
pub mod session;
pub mod tools;

#[cfg(feature = "llm")]
pub mod model;

#[cfg(feature = "rag")]
pub mod embed;

pub use error::RecordError;
pub use format::{Entry, FORMAT_VERSION, Header, Kind, Recording};
pub use node::instrument_registry;
pub use rules::Rules;
pub use session::{Lookup, Mode, RecordingConfig, Session, Summary};
pub use tools::instrument_tools;

#[cfg(feature = "llm")]
pub use model::instrument_models;

#[cfg(feature = "rag")]
pub use embed::instrument_embedder;
#[cfg(feature = "rag")]
pub use graphrt_rag::RagError;
