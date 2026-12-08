//! What the tool log tells the memory and the context guard.

#[cfg(all(feature = "context", feature = "skills"))]
use graphrt_core::skill::{LOAD_SKILL_TOOL, SKILL_PROVIDER};

#[cfg(feature = "context")]
use crate::types::Message;
#[cfg(all(feature = "context", feature = "skills", feature = "learning"))]
use crate::types::Role;

#[cfg(all(feature = "context", feature = "skills", feature = "learning"))]
use super::calls::NOTES_STILL_APPLY;
#[cfg(any(feature = "memory", feature = "context"))]
use super::state::ToolLogEntry;

/// Characters of a tool call's arguments and result in a [`turn_digest`].
#[cfg(feature = "memory")]
const DIGEST_ARGUMENTS_CHARS: usize = 200;

#[cfg(feature = "memory")]
const DIGEST_RESULT_CHARS: usize = 300;

/// Characters of a whole [`turn_digest`].
#[cfg(feature = "memory")]
const DIGEST_CHARS: usize = 2_000;

/// What the tools did in this run, short enough to send with the next turn
/// of a conversation (output `turn_digest`): per call the tool, its
/// arguments and the start of its result, from what the model saw, with the
/// run's secrets masked. Memory tools are left out: what they return is
/// recalled again when it matters. `None` when no tool was called.
#[cfg(feature = "memory")]
pub(super) fn turn_digest(log: &[ToolLogEntry], secrets: Option<&graphrt_core::redact::SecretSet>) -> Option<String> {
    // Secrets are masked before anything is cut, so no part of one survives a cut.
    let scrub = |text: &str| -> String {
        match secrets {
            Some(secrets) => secrets.scrub(text).into_owned(),
            None => text.to_owned(),
        }
    };
    let cut = |text: &str, max: usize| -> String {
        let text = scrub(text);
        let flat: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        match flat.char_indices().nth(max) {
            Some((at, _)) => format!("{}...", flat.get(..at).unwrap_or_default()),
            None => flat,
        }
    };
    let mut digest = String::new();
    for entry in log.iter().filter(|e| e.provider != crate::memory::MEMORY_PROVIDER) {
        let arguments = cut(&entry.arguments.to_string(), DIGEST_ARGUMENTS_CHARS);
        let line = match entry.is_error {
            true => format!("- {}({arguments}) failed: {}\n", entry.name, cut(&entry.result, DIGEST_RESULT_CHARS)),
            false => format!("- {}({arguments}) returned: {}\n", entry.name, cut(&entry.result, DIGEST_RESULT_CHARS)),
        };
        if digest.chars().count() + line.chars().count() > DIGEST_CHARS {
            digest.push_str("- (more calls left out)\n");
            break;
        }
        digest.push_str(&line);
    }
    if digest.is_empty() {
        return None;
    }
    // Once more over the whole: a secret could also be split across a name and its arguments.
    Some(scrub(digest.trim_end()))
}

/// Notes saved earlier in this node run, from its tool log.
#[cfg(feature = "memory")]
pub(super) fn memory_writes(log: &[ToolLogEntry]) -> usize {
    log.iter().filter(|e| e.provider == crate::memory::MEMORY_PROVIDER && e.tool == "remember" && !e.is_error).count()
}

/// The tool results the context guard must leave alone, as the id of the
/// call and the text the model was shown: the instructions of the skills
/// loaded in this run. Their tools stay on offer, so the model must keep the
/// text that says how to use them. A skill that was loaded twice is listed
/// once, where it was loaded last.
#[cfg(feature = "context")]
pub(super) fn pinned_results<'a>(log: &'a [ToolLogEntry], messages: &[Message]) -> Vec<(&'a str, String)> {
    #[cfg(feature = "skills")]
    let pinned = {
        let mut pinned: Vec<(&str, String)> = Vec::new();
        let loads = log.iter().filter(|e| e.provider == SKILL_PROVIDER && e.tool == LOAD_SKILL_TOOL && !e.is_error);
        for entry in loads {
            pinned.retain(|(_, text)| shown_skill(text) != entry.result);
            pinned.push((&entry.id, shown_text(entry, messages)));
        }
        pinned
    };
    #[cfg(not(feature = "skills"))]
    let pinned = {
        let _ = (log, messages);
        Vec::new()
    };
    pinned
}

/// The text of a skill without the sentence the agent may add after it.
#[cfg(all(feature = "context", feature = "skills"))]
fn shown_skill(text: &str) -> &str {
    #[cfg(feature = "learning")]
    let text = text.strip_suffix(NOTES_STILL_APPLY).unwrap_or(text);
    text
}

/// What the model was shown for `entry`: its result, or its result with the
/// sentence [`push_result`] adds when learned notes apply.
#[cfg(all(feature = "context", feature = "skills"))]
fn shown_text(entry: &ToolLogEntry, messages: &[Message]) -> String {
    #[cfg(feature = "learning")]
    {
        let with_notes = format!("{}{NOTES_STILL_APPLY}", entry.result);
        let shown = messages.iter().any(|message| {
            message.role == Role::Tool
                && message.tool_call_id.as_deref() == Some(entry.id.as_str())
                && message.text() == with_notes
        });
        if shown {
            return with_notes;
        }
    }
    let _ = messages;
    entry.result.clone()
}
