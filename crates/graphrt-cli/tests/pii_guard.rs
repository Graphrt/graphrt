//! `examples/pii-guard/support-reply.yaml` end to end: the document-level `pii_guard: block`,
//! with a model served from recorded responses. No value of personal data may reach an error,
//! an event or the model.
#![cfg(feature = "pii-guard")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::process::{Command, Output};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn reply(extra: &[&str], message: &str) -> Output {
    let mut args = vec![
        "run",
        "examples/pii-guard/support-reply.yaml",
        "--providers",
        "examples/pii-guard/providers.replay.yaml",
        "-i",
    ];
    let message = format!("message={message}");
    args.push(&message);
    args.extend_from_slice(extra);
    Command::new(env!("CARGO_BIN_EXE_graphrt")).args(&args).current_dir(root()).output().expect("spawn graphrt")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

// Invented values.
const EMAIL: &str = "budi.santoso@example.com";
const PHONE: &str = "0812-3456-7890";
const NIK: &str = "3273014505900002";

#[test]
fn personal_data_stops_the_run_before_the_model_and_leaks_nowhere() {
    let events = std::env::temp_dir().join(format!("graphrt-pii-trace-{}.json", std::process::id()));
    let out = reply(&["--provenance-out", events.to_str().unwrap()], &format!("Call {PHONE}, mail {EMAIL}, NIK {NIK}"));
    assert!(!out.status.success());
    let stderr = text(&out.stderr);
    assert!(stderr.contains("pii_detected"), "{stderr}");
    assert!(stderr.contains("1 email") && stderr.contains("1 phone") && stderr.contains("1 nik"), "{stderr}");
    assert!(stderr.contains("message 2 (user)"), "{stderr}");
    // The replay provider has no cassette for this input: a call would have said so.
    assert!(!stderr.contains("no cassette"), "the model was not called: {stderr}");
    let everything = format!("{stderr}{}{}", text(&out.stdout), std::fs::read_to_string(&events).unwrap_or_default());
    let _ = std::fs::remove_file(&events);
    for value in [EMAIL, PHONE, NIK, "budi", "3273", "0812"] {
        assert!(!everything.contains(value), "{value} leaked: {everything}");
    }
}

#[test]
fn masked_tokens_and_clean_messages_pass() {
    for message in ["Mail [EMAIL_1] and call [PHONE_1]", "My order is late, please call me back"] {
        let out = reply(&[], message);
        assert!(out.status.success(), "{message}: {}", text(&out.stderr));
        assert!(text(&out.stdout).contains("\"reply\""), "{}", text(&out.stdout));
    }
}
