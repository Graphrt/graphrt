//! Turning what happened in runs into lesson proposals, outside the run.
//!
//! Two steps, kept apart on purpose:
//!
//! 1. [`Learner::observe`] records a signal (feedback on a run, how a run
//!    ended). It appends one line to a file and does nothing else, so a host
//!    can call it on the request path.
//! 2. [`Learner::distill`] reads the recorded signals and turns them into
//!    proposals. A host runs it when it likes: from a command, on a timer,
//!    when the app is idle. It never runs inside an agent's run.
//!
//! What becomes a proposal:
//!
//! - **Feedback with a comment** becomes a proposal with the comment as its
//!   text. It is the person's own words, so its trust is
//!   [`Trust::User`](crate::lesson::Trust::User) when the host authenticated
//!   them, and [`Trust::Derived`](crate::lesson::Trust::Derived) otherwise.
//! - **Everything else** (failed runs, feedback without a comment, run
//!   content) is handed to a [`Distiller`], when the host supplies one. A
//!   distiller is usually a model. Whatever it returns is
//!   [`Trust::Derived`](crate::lesson::Trust::Derived): it was produced from
//!   content nobody vouched for, so it always waits for the owner.

use std::io::Write;
use std::sync::Arc;

use futures::future::BoxFuture;
use graphrt_core::private_fs;
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::lesson::{Lesson, LessonKind, Signal, check_agent, check_user};
use crate::store::{LessonStore, Proposal, now_ms};

const OBSERVATIONS_FILE: &str = "observations.jsonl";

/// The mark of a queue line whose ids carry their source (every line written
/// since sources). A line without it was queued before: its ids are bare,
/// however they read (`user/bob` named with the API key is not the verified `bob`).
const IDS_SCOPED: &str = "ids_scoped";
/// The queue stops growing at this size. Later signals are dropped until it is distilled.
pub const MAX_QUEUE_BYTES: u64 = 1024 * 1024;
/// Longest feedback comment or run excerpt kept in the queue, in characters.
pub const MAX_OBSERVATION_CHARS: usize = 2_000;
/// Most candidates taken from one [`Distiller`] call.
pub const MAX_CANDIDATES: usize = 20;

/// What was observed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ObservationKind {
    /// A person rated or commented on a run.
    Feedback {
        /// A score, when one was given. Below zero or `false` style values mean "bad".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<f64>,
        /// What the person wrote.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        comment: Option<String>,
        /// Who gave it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author: Option<String>,
        /// Whether the host verified who the author is.
        #[serde(default)]
        authenticated: bool,
    },
    /// A run failed.
    RunFailed {
        /// The error, with secrets already masked.
        error: String,
    },
    /// A run finished.
    RunSucceeded,
}

/// One recorded signal.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    /// The agent the run belonged to.
    pub agent: String,
    /// The user the run was for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// The run.
    pub run_id: String,
    /// What was observed.
    #[serde(flatten)]
    pub kind: ObservationKind,
    /// A short excerpt of the run (the request and the answer), with secrets
    /// already masked. Run content is untrusted: it is only ever shown to a
    /// person as evidence or handed to a [`Distiller`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    /// When it was recorded, in milliseconds since the Unix epoch.
    #[serde(default)]
    pub at_ms: u64,
}

/// A lesson a [`Distiller`] suggests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// What kind of thing it is.
    pub kind: LessonKind,
    /// The lesson.
    pub text: String,
    /// The run it was drawn from, when it is one of the observed runs.
    pub run_id: Option<String>,
}

/// Something that reads observations and suggests lessons: usually a model
/// with a reflection prompt. Its output is never trusted.
pub trait Distiller: Send + Sync {
    /// Suggest lessons for `agent` from `observations`.
    fn distill<'a>(
        &'a self,
        agent: &'a str,
        observations: &'a [Observation],
    ) -> BoxFuture<'a, Result<Vec<Candidate>, String>>;
}

/// What one [`Learner::distill`] pass did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DistillReport {
    /// Signals read from the queue.
    pub observations: usize,
    /// Lessons proposed or, where the policy allows, approved.
    pub lessons: Vec<Lesson>,
    /// Suggestions that were not recorded, with the reason.
    pub skipped: Vec<String>,
    /// Feedback comments that could not be recorded for now (too many open
    /// proposals, a full scope, a write error) and stay in the queue for the
    /// next pass. A comment that can never be recorded (text that is not
    /// valid) is dropped and only listed in `skipped`.
    pub kept: usize,
}

/// Records signals and turns them into proposals.
#[derive(Clone, Debug)]
pub struct Learner {
    store: Arc<LessonStore>,
}

impl Learner {
    /// A learner that writes proposals to `store`.
    pub fn new(store: Arc<LessonStore>) -> Self {
        Self { store }
    }

    /// Record a signal. Cheap: one appended line, no model call.
    ///
    /// Returns `false` when the signal was dropped because the queue is full.
    ///
    /// # Errors
    /// [`Error::InvalidAgent`], [`Error::InvalidUser`], or a write error.
    pub fn observe(&self, mut observation: Observation) -> Result<bool, Error> {
        check_agent(&observation.agent)?;
        if let Some(user) = &observation.user {
            check_user(user)?;
        }
        let dir = self.store.agent_dir(&observation.agent);
        let path = dir.join(OBSERVATIONS_FILE);
        observation.at_ms = now_ms();
        observation.excerpt = observation.excerpt.as_deref().map(cut);
        match &mut observation.kind {
            ObservationKind::Feedback { comment, .. } => *comment = comment.as_deref().map(cut),
            ObservationKind::RunFailed { error } => *error = cut(error),
            ObservationKind::RunSucceeded => {}
        }
        let mut line = queue_line(&observation, true)?;
        line.push('\n');
        // Under the agent's lock: a forget or a distill rewriting the queue cannot drop this line.
        self.store.locked(&observation.agent, || {
            if std::fs::metadata(&path).is_ok_and(|metadata| metadata.len() >= MAX_QUEUE_BYTES) {
                return Ok(false);
            }
            private_fs::create_dir_all(&dir).map_err(|e| Error::io(&dir, &e))?;
            let mut file = private_fs::append_file(&path).map_err(|e| Error::io(&path, &e))?;
            file.write_all(line.as_bytes()).map_err(|e| Error::io(&path, &e))?;
            Ok(true)
        })
    }

    /// The signals waiting to be distilled, oldest first.
    ///
    /// # Errors
    /// [`Error::InvalidAgent`], or a read error.
    pub fn pending(&self, agent: &str) -> Result<Vec<Observation>, Error> {
        Ok(read_queue(&self.store, agent)?.into_iter().map(|(observation, _)| observation).collect())
    }

    /// Turn the waiting signals of `agent` into proposals and empty the queue.
    ///
    /// Feedback comments become proposals directly. With a `distiller`, the
    /// signals are also handed to it and each suggestion becomes a proposal
    /// with [`Trust::Derived`](crate::lesson::Trust::Derived). A failing
    /// distiller is reported in the result and does not lose the comments.
    ///
    /// # Errors
    /// [`Error::InvalidAgent`], or a read or write error. A single suggestion
    /// that cannot be recorded is listed in [`DistillReport::skipped`].
    pub async fn distill(&self, agent: &str, distiller: Option<&dyn Distiller>) -> Result<DistillReport, Error> {
        let queued = read_queue(&self.store, agent)?;
        let mut report = DistillReport { observations: queued.len(), ..DistillReport::default() };
        if queued.is_empty() {
            return Ok(report);
        }
        let observations: Vec<Observation> = queued.iter().map(|(observation, _)| observation.clone()).collect();
        let mut kept: Vec<(Observation, bool)> = Vec::new();
        for (observation, marked) in &queued {
            let ObservationKind::Feedback { comment: Some(comment), author, authenticated, .. } = &observation.kind
            else {
                continue;
            };
            if comment.trim().is_empty() {
                continue;
            }
            let proposal = Proposal {
                agent: agent.to_owned(),
                subject_user: observation.user.clone(),
                kind: LessonKind::Correction,
                text: comment.clone(),
                signal: Signal::Feedback,
                run_id: Some(observation.run_id.clone()),
                author: author.clone(),
                author_authenticated: *authenticated,
                evidence: observation.excerpt.clone(),
            };
            if !self.record(proposal, *marked, std::slice::from_ref(observation), &mut report) {
                kept.push((observation.clone(), *marked));
            }
        }
        if let Some(distiller) = distiller {
            match distiller.distill(agent, &observations).await {
                Ok(candidates) => {
                    for candidate in candidates.into_iter().take(MAX_CANDIDATES) {
                        // A suggestion is tied to the user of the run it names. One that
                        // names no observed run applies to nobody in particular, and
                        // still waits for the owner like every derived lesson.
                        let found = candidate
                            .run_id
                            .as_deref()
                            .and_then(|run| queued.iter().find(|(observation, _)| observation.run_id == run));
                        let source = found.map(|(observation, _)| observation);
                        let marked = found.is_none_or(|(_, marked)| *marked);
                        let proposal = Proposal {
                            agent: agent.to_owned(),
                            subject_user: source.and_then(|observation| observation.user.clone()),
                            kind: candidate.kind,
                            text: candidate.text,
                            signal: Signal::Reflection,
                            run_id: source.map(|observation| observation.run_id.clone()),
                            author: None,
                            author_authenticated: false,
                            evidence: source.and_then(|observation| observation.excerpt.clone()),
                        };
                        // Drawn from every signal the model read: refused when any of them was
                        // forgotten meanwhile, even one that names another run or none.
                        self.record(proposal, marked, &observations, &mut report);
                    }
                }
                Err(message) => report.skipped.push(format!("the distiller failed: {}", cut(&message))),
            }
        }
        report.kept = kept.len();
        // Under the agent's lock, against the queue as it is now: signals queued while this
        // pass ran stay, and signals a forget took meanwhile are not written back.
        self.store.locked(agent, || {
            let now = read_queue(&self.store, agent)?;
            let left: Vec<(Observation, bool)> =
                now.into_iter().filter(|line| !queued.contains(line) || kept.contains(line)).collect();
            requeue(&self.store, agent, &left)
        })?;
        Ok(report)
    }

    /// Propose and note the outcome in `report`. Returns `false` when the
    /// proposal failed for a reason that may pass later, so its signal is
    /// worth keeping.
    fn record(&self, proposal: Proposal, marked: bool, sources: &[Observation], report: &mut DistillReport) -> bool {
        // A signal queued before sources has bare ids, however they read.
        let ids_scoped = marked && crate::store::scoped_ids(&proposal);
        match self.store.propose_as(proposal, ids_scoped, sources) {
            Ok(lesson) => {
                if !report.lessons.iter().any(|known| known.id == lesson.id) {
                    report.lessons.push(lesson);
                }
                true
            }
            Err(error) => {
                let retry = matches!(error, Error::TooManyProposals { .. } | Error::Full { .. } | Error::Io { .. });
                report.skipped.push(error.to_string());
                !retry
            }
        }
    }
}

/// The queue line of `observation`, marked when its ids carry their source.
fn queue_line(observation: &Observation, ids_scoped: bool) -> Result<String, Error> {
    let mut value = serde_json::to_value(observation).map_err(|e| Error::Damaged(e.to_string()))?;
    if ids_scoped && let Some(fields) = value.as_object_mut() {
        fields.insert(IDS_SCOPED.to_owned(), serde_json::Value::Bool(true));
    }
    serde_json::to_string(&value).map_err(|e| Error::Damaged(e.to_string()))
}

/// The queue of `agent`, oldest first, each signal with whether its ids carry their source.
fn read_queue(store: &LessonStore, agent: &str) -> Result<Vec<(Observation, bool)>, Error> {
    check_agent(agent)?;
    let path = store.agent_dir(agent).join(OBSERVATIONS_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Error::io(path, &error)),
    };
    // A line that does not parse (a torn write) is skipped, not fatal.
    Ok(text.lines().filter_map(parse_line).filter(|(observation, _)| observation.agent == agent).collect())
}

/// Whether every one of `observations` is still in the queue of `agent` (read under the agent's lock).
pub(crate) fn still_queued(store: &LessonStore, agent: &str, observations: &[Observation]) -> Result<bool, Error> {
    let queued = read_queue(store, agent)?;
    Ok(observations.iter().all(|observation| queued.iter().any(|(known, _)| known == observation)))
}

/// Remove the queued signals of `agent` that `keep` refuses, for a forget,
/// and the lines that cannot be read (a torn write) that hold one of `named`
/// as a JSON string. Returns how many lines were removed; the queue is not
/// rewritten when none was. Runs under the agent's lock.
pub(crate) fn forget_queued(
    store: &LessonStore,
    agent: &str,
    named: &[&str],
    keep: impl Fn(&Observation, bool) -> bool,
) -> Result<usize, Error> {
    let path = store.agent_dir(agent).join(OBSERVATIONS_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(Error::io(path, &error)),
    };
    let needles: Vec<String> = named.iter().filter_map(|name| serde_json::to_string(name).ok()).collect();
    let mut removed = 0;
    let mut left = String::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let kept = match parse_line(line) {
            Some((observation, marked)) => observation.agent != agent || keep(&observation, marked),
            None => !needles.iter().any(|needle| line.contains(needle.as_str())),
        };
        if kept {
            left.push_str(line);
            left.push('\n');
        } else {
            removed += 1;
        }
    }
    if removed > 0 {
        write_queue(store, agent, &left)?;
    }
    Ok(removed)
}

/// A queue line as a signal and whether its ids carry their source; `None` for a line that cannot be read.
fn parse_line(line: &str) -> Option<(Observation, bool)> {
    let value = serde_json::from_str::<serde_json::Value>(line).ok()?;
    let marked = value.get(IDS_SCOPED).and_then(serde_json::Value::as_bool) == Some(true);
    serde_json::from_value::<Observation>(value).ok().map(|observation| (observation, marked))
}

/// Replace the queue with `kept` (empty: remove it).
fn requeue(store: &LessonStore, agent: &str, kept: &[(Observation, bool)]) -> Result<(), Error> {
    let dir = store.agent_dir(agent);
    let path = dir.join(OBSERVATIONS_FILE);
    if kept.is_empty() {
        return match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Error::io(path, &error)),
        };
    }
    let mut text = String::new();
    for (observation, marked) in kept {
        text.push_str(&queue_line(observation, *marked)?);
        text.push('\n');
    }
    write_queue(store, agent, &text)
}

/// Replace the queue with `text` (lines as they are).
fn write_queue(store: &LessonStore, agent: &str, text: &str) -> Result<(), Error> {
    let dir = store.agent_dir(agent);
    let path = dir.join(OBSERVATIONS_FILE);
    if text.is_empty() {
        return match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Error::io(path, &error)),
        };
    }
    // A new file renamed over the old one: a crash leaves the old queue or the new one.
    let temporary = dir.join(format!("{OBSERVATIONS_FILE}.{}", crate::store::unique_suffix()));
    private_fs::write(&temporary, text).map_err(|e| Error::io(&temporary, &e))?;
    std::fs::rename(&temporary, &path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        Error::io(path, &error)
    })
}

/// Text on one line, visible characters only, cut to [`MAX_OBSERVATION_CHARS`].
fn cut(text: &str) -> String {
    use graphrt_skill::text::{hidden_character, shorten, single_line};
    let visible: String = text.chars().filter(|c| hidden_character(c.encode_utf8(&mut [0; 4])).is_none()).collect();
    shorten(&single_line(&visible), MAX_OBSERVATION_CHARS)
}
