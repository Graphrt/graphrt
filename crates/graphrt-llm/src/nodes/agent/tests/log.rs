//! What the tool log tells the memory and the context guard.

#[cfg(all(feature = "context", feature = "skills"))]
use graphrt_core::skill::{LOAD_SKILL_TOOL, SKILL_PROVIDER};

#[cfg(all(feature = "context", feature = "skills", feature = "learning"))]
use crate::nodes::agent::calls::NOTES_STILL_APPLY;
#[cfg(all(feature = "context", feature = "skills"))]
use crate::nodes::agent::log::pinned_results;
#[cfg(feature = "memory")]
use crate::nodes::agent::log::turn_digest;
use crate::nodes::agent::state::ToolLogEntry;
#[cfg(all(feature = "context", feature = "skills", feature = "learning"))]
use crate::types::ToolCall;

use super::*;

#[cfg(feature = "memory")]
#[test]
fn the_turn_digest_masks_a_secret_even_where_a_result_is_cut() {
    let secret = "s3cr3t-0123456789abcdef";
    let secrets = graphrt_core::redact::SecretSet::new();
    secrets.observe_plaintext(secret);
    // The secret starts just before the cut of 300 characters.
    let result = format!("{}{secret} and more", "x".repeat(290));
    let entry = |provider: &str| ToolLogEntry {
        id: "c1".into(),
        name: "fetch".into(),
        provider: provider.into(),
        tool: "fetch".into(),
        arguments: json!({"token": secret}),
        result: result.clone(),
        is_error: false,
        images: 0,
        ui: Vec::new(),
        #[cfg(feature = "tool-files")]
        files: Vec::new(),
    };
    let digest = turn_digest(&[entry("web"), entry(crate::memory::MEMORY_PROVIDER)], Some(&secrets)).unwrap();
    assert!(!digest.contains(&secret[..8]), "{digest}");
    assert_eq!(digest.lines().count(), 1, "memory tools are left out: {digest}");
    assert!(turn_digest(&[], Some(&secrets)).is_none());
}

#[cfg(all(feature = "context", feature = "skills"))]
#[test]
fn the_instructions_of_loaded_skills_are_pinned() {
    let entry = |id: &str, provider: &str, tool: &str, result: &str, is_error: bool| ToolLogEntry {
        id: id.into(),
        name: tool.into(),
        provider: provider.into(),
        tool: tool.into(),
        arguments: json!({}),
        result: result.into(),
        is_error,
        images: 0,
        ui: Vec::new(),
        #[cfg(feature = "tool-files")]
        files: Vec::new(),
    };
    let log = vec![
        entry("call_0", SKILL_PROVIDER, LOAD_SKILL_TOOL, "refund rules", false),
        entry("call_0", SKILL_PROVIDER, LOAD_SKILL_TOOL, "no such skill", true),
        entry("call_0", "web", "page", "a page", false),
        entry("call_0", "web", LOAD_SKILL_TOOL, "not a skill", false),
        entry("call_1", SKILL_PROVIDER, LOAD_SKILL_TOOL, "shipping rules", false),
        // The same skill again: only where it was loaded last.
        entry("call_2", SKILL_PROVIDER, LOAD_SKILL_TOOL, "refund rules", false),
    ];
    let pinned = pinned_results(&log, &[]);
    assert_eq!(pinned, [("call_1", "shipping rules".to_owned()), ("call_2", "refund rules".to_owned())]);

    // With learned notes the model was shown a sentence more: that is the text to keep.
    #[cfg(feature = "learning")]
    {
        let messages = vec![
            Message::tool("call_1", "shipping rules"),
            Message::tool("call_2", format!("refund rules{NOTES_STILL_APPLY}")),
        ];
        let pinned = pinned_results(&log, &messages);
        assert_eq!(
            pinned,
            [("call_1", "shipping rules".to_owned()), ("call_2", format!("refund rules{NOTES_STILL_APPLY}"))]
        );
        // And the trim leaves exactly that message alone.
        let mut conversation = vec![Message::system("s"), Message::user("q")];
        for (id, text) in [("call_2", messages[1].text()), ("call_3", "r".repeat(40_000))] {
            conversation.push(Message {
                tool_calls: vec![ToolCall { id: id.into(), name: "t".into(), arguments: "{}".into() }],
                ..Message::assistant("")
            });
            conversation.push(Message::tool(id, text));
        }
        conversation.push(Message::user("next"));
        conversation.push(Message::assistant("ok"));
        let borrowed: Vec<(&str, &str)> = pinned.iter().map(|(id, text)| (*id, text.as_str())).collect();
        let scope = crate::context::Scope { pinned: &borrowed, tail: 0 };
        let keep = crate::context::Keep { tool_results: 0, turns: 1 };
        crate::context::trim(&mut conversation, 100, 100, keep, scope);
        assert!(conversation.iter().any(|m| m.text() == messages[1].text()), "the loaded skill was trimmed");
        assert!(!conversation.iter().any(|m| m.text().len() >= 40_000), "the other result was trimmed");
    }
}
