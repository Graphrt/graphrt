//! A recording session: one file, shared by every call of a run.

use std::fmt::Write as _;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::Deserialize;
use serde_json::Value;

use crate::error::RecordError;
use crate::format::{Entry, Header, Kind, Recording, line_of};
use crate::rules::{Rules, diff, key_of};

/// What a session does with calls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Make every call for real and write it to a new recording.
    Record,
    /// Serve every call from the recording; a call it does not have fails the run.
    #[default]
    Replay,
    /// Serve the calls the recording has, make the others for real and add them to it.
    Auto,
}

impl Mode {
    /// Parse `record`, `replay` or `auto` (case-insensitive).
    ///
    /// @throws RecordError - any other text.
    pub fn parse(text: &str) -> Result<Self, RecordError> {
        match text.trim().to_ascii_lowercase().as_str() {
            "record" => Ok(Self::Record),
            "replay" => Ok(Self::Replay),
            "auto" => Ok(Self::Auto),
            other => Err(RecordError::Config(format!(
                "unknown recording mode `{other}` (expected `record`, `replay` or `auto`)"
            ))),
        }
    }

    /// Whether calls may be served from the recording.
    pub fn serves(self) -> bool {
        self != Self::Record
    }

    /// Whether calls may be made for real (and recorded).
    pub fn goes_live(self) -> bool {
        self != Self::Replay
    }

    fn name(self) -> &'static str {
        match self {
            Self::Record => "record",
            Self::Replay => "replay",
            Self::Auto => "auto",
        }
    }
}

/// The `recording` block of a project config, and what the flags build.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordingConfig {
    /// The recording file. `{workflow}` stands for the workflow file's name without its extension.
    pub file: PathBuf,
    #[serde(default)]
    pub mode: Mode,
    /// Fields to keep out of the file, besides the credentials that are always removed.
    #[serde(default)]
    pub redact: Vec<String>,
    /// Fields a replay does not compare (ids and times of your own).
    #[serde(default)]
    pub ignore: Vec<String>,
}

#[derive(Debug)]
struct Slot {
    entry: Entry,
    canonical: Value,
    key: String,
    used: bool,
}

#[derive(Debug)]
struct State {
    slots: Vec<Slot>,
    writer: Option<File>,
    next_seq: u64,
    served: usize,
    recorded: usize,
    misses: Vec<String>,
}

/// What a finished session did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// Calls served from the recording.
    pub served: usize,
    /// Calls made for real and written to the recording.
    pub recorded: usize,
    /// Calls the recording did not have, as the messages the run saw.
    pub misses: Vec<String>,
    /// Recorded calls the run never asked for, one line each.
    pub unused: Vec<String>,
}

/// What a lookup found.
#[derive(Debug)]
pub enum Lookup {
    /// The recorded call, now marked as used.
    Hit(Box<Entry>),
    /// No unused recorded call matches; the text says what is closest.
    Miss(String),
}

/// One recording file, shared by the wrappers of a run.
#[derive(Debug)]
pub struct Session {
    mode: Mode,
    path: PathBuf,
    rules: Rules,
    state: Mutex<State>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// How many closest lines a miss shows.
const DIFF_LINES: usize = 6;

impl Session {
    /// Open the recording of `config` in its mode.
    ///
    /// `record` starts a new file (an old one is replaced), `replay` needs the
    /// file, `auto` reads it when there is one and appends to it.
    ///
    /// @throws RecordError - the file cannot be read or written, or is not a recording.
    pub fn open(path: &Path, mode: Mode, rules: Rules, created_by: Option<&str>) -> Result<Arc<Self>, RecordError> {
        let io = |what: &str, e: std::io::Error| RecordError::Io(format!("{what} `{}`: {e}", path.display()));
        let loaded = match mode {
            Mode::Record => None,
            Mode::Replay => Some(Recording::load(path).map_err(|e| match e {
                RecordError::Io(_) if !path.exists() => RecordError::Config(format!(
                    "recording `{}` does not exist: make it with `--record {}`",
                    path.display(),
                    path.display()
                )),
                other => other,
            })?),
            Mode::Auto => path.exists().then(|| Recording::load(path)).transpose()?,
        };
        let writer = if mode.goes_live() {
            if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir).map_err(|e| io("cannot create the folder of", e))?;
            }
            // Recordings hold prompts and answers: owner-only, like every run artifact.
            let mut file = if loaded.is_some() {
                graphrt_core::private_fs::append_file(path)
            } else {
                graphrt_core::private_fs::create_file(path)
            }
            .map_err(|e| io("cannot write recording", e))?;
            if loaded.is_none() {
                file.write_all(line_of(&Header::new(created_by.map(str::to_owned)))?.as_bytes())
                    .map_err(|e| io("cannot write recording", e))?;
            }
            Some(file)
        } else {
            None
        };
        let entries = loaded.map(|recording| recording.entries).unwrap_or_default();
        let next_seq = entries.iter().map(|entry| entry.seq).max().unwrap_or(0) + 1;
        let slots = entries
            .into_iter()
            .map(|entry| {
                let canonical = rules.canonical(&entry.input);
                let key = key_of(entry.kind.as_str(), &entry.target, &canonical);
                Slot { entry, canonical, key, used: false }
            })
            .collect();
        let state = State { slots, writer, next_seq, served: 0, recorded: 0, misses: Vec::new() };
        Ok(Arc::new(Self { mode, path: path.to_path_buf(), rules, state: Mutex::new(state) }))
    }

    /// The mode of the session.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The recording file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The rules in effect.
    pub fn rules(&self) -> &Rules {
        &self.rules
    }

    /// The distinct targets the recording has for `kind`, in file order. The
    /// run uses them to stand in for providers that are not configured.
    pub fn targets(&self, kind: Kind) -> Vec<String> {
        let state = lock(&self.state);
        let mut seen: Vec<String> = Vec::new();
        for slot in state.slots.iter().filter(|slot| slot.entry.kind == kind) {
            if !seen.contains(&slot.entry.target) {
                seen.push(slot.entry.target.clone());
            }
        }
        seen
    }

    /// Find the recorded call that matches `input`, preferring the one a node
    /// of the same id made, and mark it used. Each recorded call is served once.
    pub fn lookup(&self, kind: Kind, target: &str, node: Option<&str>, input: &Value) -> Lookup {
        let redacted = self.rules.redacted(input);
        let canonical = self.rules.canonical(&redacted);
        let key = key_of(kind.as_str(), target, &canonical);
        let mut state = lock(&self.state);
        let matching = |slot: &Slot| !slot.used && slot.key == key;
        let pick = state
            .slots
            .iter()
            .position(|slot| matching(slot) && slot.entry.node.as_deref() == node)
            .or_else(|| state.slots.iter().position(matching));
        if let Some(index) = pick
            && let Some(slot) = state.slots.get_mut(index)
        {
            slot.used = true;
            let entry = slot.entry.clone();
            state.served += 1;
            return Lookup::Hit(Box::new(entry));
        }
        Lookup::Miss(self.explain_miss(&state, kind, target, node, &key, &canonical))
    }

    fn explain_miss(
        &self,
        state: &State,
        kind: Kind,
        target: &str,
        node: Option<&str>,
        key: &str,
        canonical: &Value,
    ) -> String {
        let who = node.map_or_else(String::new, |node| format!(" for node `{node}`"));
        let mut text =
            format!("replay: no recorded {} call{who} ({target}) in `{}`.", kind.as_str(), self.path.display());
        let same: Vec<&Slot> =
            state.slots.iter().filter(|s| s.entry.kind == kind && s.entry.target == target).collect();
        if let Some(spent) = same.iter().find(|slot| slot.key == key) {
            let _written = write!(
                text,
                "\nThe recording has this call (#{}) but it was already replayed: the run makes it more often than it was recorded.",
                spent.entry.seq
            );
        } else if same.is_empty() {
            let mut others: Vec<&str> = Vec::new();
            for slot in state.slots.iter().filter(|s| s.entry.kind == kind) {
                if !others.contains(&slot.entry.target.as_str()) {
                    others.push(&slot.entry.target);
                }
            }
            others.truncate(8);
            let _written = write!(
                text,
                "\nThe recording has no {} call of this target; it has: {}.",
                kind.as_str(),
                if others.is_empty() { "none".to_owned() } else { others.join(", ") }
            );
        } else {
            let closest = same
                .iter()
                .map(|slot| (diff(&slot.canonical, canonical, DIFF_LINES), *slot))
                .min_by_key(|(lines, slot)| (slot.used, lines.len(), slot.entry.node.as_deref() != node));
            if let Some((lines, slot)) = closest {
                let from = slot.entry.node.as_deref().map_or_else(String::new, |n| format!(" of node `{n}`"));
                let _written = write!(text, "\nClosest recorded call: #{}{from}. It differs at:", slot.entry.seq);
                for line in lines {
                    let _written = write!(text, "\n  - {line}");
                }
            }
        }
        let _written = write!(
            text,
            "\nRecord it again with `--record {}`, or add the missing calls with `--replay {} --record-missing`.",
            self.path.display(),
            self.path.display()
        );
        text
    }

    /// Remember that a replayed run asked for a call the recording does not
    /// have, and return the message. The run fails at its end even when a node
    /// swallowed the error (an agent hands a failed tool call back to its model).
    pub fn miss(&self, message: String) -> String {
        lock(&self.state).misses.push(message.clone());
        message
    }

    /// Write a call made for real. `output` is `Ok` with what came back or
    /// `Err` with a node's error. Credentials are removed first.
    ///
    /// @throws RecordError - the file cannot be written.
    pub fn record(
        &self,
        kind: Kind,
        target: &str,
        node: Option<&str>,
        input: &Value,
        output: Result<&Value, &Value>,
    ) -> Result<(), RecordError> {
        self.record_timed(kind, target, node, input, output, None)
    }

    /// [`Session::record`] with how long the call took, in milliseconds.
    ///
    /// @throws RecordError - the file cannot be written.
    pub fn record_timed(
        &self,
        kind: Kind,
        target: &str,
        node: Option<&str>,
        input: &Value,
        output: Result<&Value, &Value>,
        ms: Option<u64>,
    ) -> Result<(), RecordError> {
        let input = self.rules.redacted(input);
        let (output, error) = match output {
            Ok(value) => (Some(self.rules.redacted(value)), None),
            Err(value) => (None, Some(self.rules.redacted(value))),
        };
        let mut state = lock(&self.state);
        let entry = Entry {
            seq: state.next_seq,
            kind,
            node: node.map(str::to_owned),
            target: target.to_owned(),
            input,
            output,
            error,
            ms,
        };
        let line = line_of(&entry)?;
        let Some(writer) = state.writer.as_mut() else {
            return Err(RecordError::Config(format!(
                "recording mode `{}` cannot write `{}`",
                self.mode.name(),
                self.path.display()
            )));
        };
        writer
            .write_all(line.as_bytes())
            .map_err(|e| RecordError::Io(format!("cannot write recording `{}`: {e}", self.path.display())))?;
        state.next_seq += 1;
        state.recorded += 1;
        let canonical = self.rules.canonical(&entry.input);
        let key = key_of(entry.kind.as_str(), &entry.target, &canonical);
        // Used already: a call of this run is not served to the same run again.
        state.slots.push(Slot { entry, canonical, key, used: true });
        Ok(())
    }

    /// What the session did, and the recorded calls the run never asked for.
    pub fn finish(&self) -> Summary {
        let mut state = lock(&self.state);
        if let Some(writer) = state.writer.as_mut() {
            let _flushed = writer.flush();
        }
        let unused = state
            .slots
            .iter()
            .filter(|slot| !slot.used)
            .map(|slot| {
                let node = slot.entry.node.as_deref().map_or_else(String::new, |n| format!(" (node `{n}`)"));
                format!("#{} {} {}{node}", slot.entry.seq, slot.entry.kind.as_str(), slot.entry.target)
            })
            .collect();
        Summary { served: state.served, recorded: state.recorded, misses: state.misses.clone(), unused }
    }
}

impl Session {
    /// The first recorded call of `kind` to `target`, served without being used up,
    /// for calls that are the same every time (the tools a provider offers).
    pub fn first(&self, kind: Kind, target: &str) -> Option<Entry> {
        let mut state = lock(&self.state);
        let slot = state.slots.iter_mut().find(|slot| slot.entry.kind == kind && slot.entry.target == target)?;
        slot.used = true;
        let entry = slot.entry.clone();
        state.served += 1;
        Some(entry)
    }
}
