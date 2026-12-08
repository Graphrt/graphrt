//! # graphrt-heal
//!
//! Workflows that mend themselves, with a person's approval.
//!
//! A production workflow breaks for reasons nobody on the team caused: an API
//! changed, a column was renamed, a date comes in another format. This crate
//! turns such a failure into a **proposal**: a small diff of the workflow's
//! YAML, proved to work, waiting for a person to accept it.
//!
//! - [`failure`]: which failures an edit can fix, and which never (a refused key,
//!   a quota, a network that is down, a bug in the logic).
//! - [`propose`]: asking a model for the smallest edit.
//! - [`edit`]: the edits as text, and the diff.
//! - [`guard`]: what an edit may never touch (secrets, permissions, plugins, hosts).
//! - [`heal`]: the loop with its limits, and the proof against recorded runs.
//!
//! Nothing here writes a file or runs a workflow: the caller supplies a
//! [`heal::Verifier`] (`graphrt heal` runs the edited workflow against
//! `graphrt run --record` recordings) and decides what to do with a
//! [`heal::Healed`].

pub mod edit;
pub mod failure;
pub mod guard;
pub mod heal;
pub mod propose;

pub use edit::{Edit, EditError, unified_diff};
pub use failure::{Blocker, Cause, Failure, Verdict, classify};
pub use guard::{Changes, Violation};
pub use heal::{
    Budget, CaseResult, HealError, Healed, Input, Outcome, Rejected, Role, Status, Verifier, VerifyError, heal,
};
pub use propose::{Attempt, Context, ModelProposer, Proposal, ProposeError, Proposed, Proposer, Sample};
