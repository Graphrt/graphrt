//! Signatures of the snapshots `graphrt serve` gives out with a paused run,
//! so a client that sends one back in `POST /v1/runs/{id}/resume` cannot
//! change it: a forged snapshot could skip a human approval or lower what the
//! run has spent against its token and cost budget.
//!
//! A signature is `v1.<hex HMAC-SHA256>` over a canonical JSON form of the
//! snapshot: object keys sorted, a float without a fraction written as an
//! integer. A client that parses and writes the snapshot again (JavaScript
//! moves integer-like keys first and writes `1.0` as `1`) still sends back one
//! that verifies. Integers beyond 2^53 do not survive JavaScript, so such a
//! snapshot fails the check.
//!
//! The key is derived from the API key, so every replica that shares the key,
//! and the next process after a restart, accepts the signature. Without an API
//! key the process signs with a secret of its own (signatures then end with
//! the process). The key is set once per process ([`init`]), by the first
//! server state built in it.

use std::hash::{BuildHasher as _, Hasher as _};
use std::sync::OnceLock;

use graphrt_core::Snapshot;
use serde_json::Value;

use crate::hex::to_hex;
use crate::webhooks::signature::hmac_sha256;

/// Prefix of a signature; the digit is the format version.
const PREFIX: &str = "v1.";
/// Separates this key derivation from every other use of the API key.
const KEY_CONTEXT: &[u8] = b"graphrt snapshot signatures v1";
/// The largest integer a JSON number of JavaScript holds exactly (2^53).
const EXACT_INTEGER: f64 = 9_007_199_254_740_992.0;

static KEY: OnceLock<[u8; 32]> = OnceLock::new();

/// Set the signing key of this process from the server's API key, unless a
/// server state set it already.
pub(crate) fn init(api_key: Option<&str>) {
    KEY.get_or_init(|| derive_key(api_key));
}

/// The signature of `snapshot`, `None` when it cannot be written as JSON.
pub(crate) fn sign(snapshot: &Snapshot) -> Option<String> {
    let canonical = canonical(snapshot)?;
    Some(format!("{PREFIX}{}", to_hex(&hmac_sha256(key(), &[KEY_CONTEXT, b"|", &canonical]))))
}

/// Whether `signature` is this server's signature of `snapshot`.
pub(crate) fn verify(snapshot: &Snapshot, signature: &str) -> bool {
    sign(snapshot).is_some_and(|expected| super::auth::constant_time_eq(expected.as_bytes(), signature.as_bytes()))
}

/// `value` (the JSON of an event or response that carries `snapshot`) with
/// `snapshot_signature` added next to it.
pub(crate) fn attach(mut value: Value, snapshot: &Snapshot) -> Value {
    if let (Some(object), Some(signature)) = (value.as_object_mut(), sign(snapshot)) {
        object.insert("snapshot_signature".to_owned(), Value::String(signature));
    }
    value
}

fn key() -> &'static [u8; 32] {
    KEY.get_or_init(|| derive_key(None))
}

fn derive_key(api_key: Option<&str>) -> [u8; 32] {
    match api_key {
        // HMAC as a key derivation: the API key itself never signs a snapshot.
        Some(api_key) => hmac_sha256(api_key.as_bytes(), &[KEY_CONTEXT]),
        None => process_secret(),
    }
}

/// 32 bytes no other process knows. `RandomState` keys SipHash with 128 bits
/// the standard library takes from the operating system, so this needs no
/// random number crate in the smallest builds.
fn process_secret() -> [u8; 32] {
    let mut secret = [0_u8; 32];
    let (words, _) = secret.as_chunks_mut::<8>();
    for (n, word) in words.iter_mut().enumerate() {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_usize(n);
        *word = hasher.finish().to_le_bytes();
    }
    hmac_sha256(&secret, &[KEY_CONTEXT])
}

/// The canonical bytes of `snapshot` as a resume would read it back: through
/// its own JSON first, which drops what decoding forgets (an optional field
/// written as `null` comes back absent), so signing and checking agree.
fn canonical(snapshot: &Snapshot) -> Option<Vec<u8>> {
    // Text and back instead of `serde_json::to_value`: the smallest builds
    // already carry these decoders, not a second serializer of every type.
    let decoded = Snapshot::from_json(&snapshot.to_json().ok()?).ok()?;
    let value: Value = serde_json::from_str(&decoded.to_json().ok()?).ok()?;
    let mut out = Vec::new();
    write_canonical(&value, &mut out).ok()?;
    Some(out)
}

/// Write `value` with sorted object keys and integral floats as integers.
///
/// @throws serde_json::Error - When a string cannot be written (never for a `Vec`).
fn write_canonical(value: &Value, out: &mut Vec<u8>) -> Result<(), serde_json::Error> {
    match value {
        Value::Object(object) => {
            let mut entries: Vec<(&String, &Value)> = object.iter().collect();
            entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
            out.push(b'{');
            for (n, (name, item)) in entries.into_iter().enumerate() {
                if n > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, name)?;
                out.push(b':');
                write_canonical(item, out)?;
            }
            out.push(b'}');
        }
        Value::Array(items) => {
            out.push(b'[');
            for (n, item) in items.iter().enumerate() {
                if n > 0 {
                    out.push(b',');
                }
                write_canonical(item, out)?;
            }
            out.push(b']');
        }
        Value::Number(number) => match number.as_f64() {
            Some(float) if number.is_f64() && float.fract() == 0.0 && float.abs() < EXACT_INTEGER => {
                // Exact: the float is an integer below 2^53.
                #[allow(clippy::cast_possible_truncation)]
                let integer = float as i64;
                out.extend_from_slice(integer.to_string().as_bytes());
            }
            _ => out.extend_from_slice(number.to_string().as_bytes()),
        },
        other => serde_json::to_writer(&mut *out, other)?,
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn snapshot(json: &str) -> Snapshot {
        Snapshot::from_json(json).unwrap()
    }

    fn paused() -> Snapshot {
        let mut snapshot = Snapshot {
            format: graphrt_core::snapshot::SNAPSHOT_FORMAT,
            run_id: "run-1".to_owned(),
            graph_fingerprint: "abc".to_owned(),
            elapsed_ms: 12,
            steps: 3,
            ..Snapshot::default()
        };
        snapshot.root.outputs.insert("ratio".to_owned(), graphrt_core::Value::Float(1.0));
        snapshot.root.outputs.insert("10".to_owned(), graphrt_core::Value::from("ten"));
        snapshot.root.outputs.insert("2".to_owned(), graphrt_core::Value::from("two"));
        snapshot
    }

    #[test]
    fn a_signature_survives_a_round_trip_through_json() {
        let original = paused();
        let signature = sign(&original).unwrap();
        assert!(signature.starts_with(PREFIX));
        let again = snapshot(&original.to_json().unwrap());
        assert!(verify(&again, &signature));
    }

    /// What a JavaScript client sends back after `JSON.parse` and `JSON.stringify`:
    /// integer-like keys first, `1.0` written as `1`.
    #[test]
    fn a_signature_survives_what_javascript_does_to_the_json() {
        let original = paused();
        let signature = sign(&original).unwrap();
        let mut json: Value = serde_json::from_str(&original.to_json().unwrap()).unwrap();
        let outputs = json["root"]["outputs"].as_object_mut().unwrap();
        let reordered: serde_json::Map<String, Value> = [
            ("2".to_owned(), outputs["2"].clone()),
            ("10".to_owned(), outputs["10"].clone()),
            ("ratio".to_owned(), serde_json::json!(1)),
        ]
        .into_iter()
        .collect();
        *outputs = reordered;
        let rewritten = snapshot(&json.to_string());
        assert!(verify(&rewritten, &signature));
    }

    #[test]
    fn a_changed_snapshot_or_signature_is_refused() {
        let original = paused();
        let signature = sign(&original).unwrap();
        let mut cheaper = original.clone();
        cheaper.usage.total_tokens = 0;
        cheaper.steps = 0;
        assert!(!verify(&cheaper, &signature));
        let mut skipped = original.clone();
        skipped.root.outputs.insert("approved".to_owned(), graphrt_core::Value::Bool(true));
        assert!(!verify(&skipped, &signature));
        assert!(!verify(&original, ""));
        assert!(!verify(&original, &signature.replace(PREFIX, "v2.")));
    }

    #[test]
    fn the_key_comes_from_the_api_key() {
        assert_eq!(derive_key(Some("key-1")), derive_key(Some("key-1")));
        assert_ne!(derive_key(Some("key-1")), derive_key(Some("key-2")));
        assert_ne!(derive_key(Some("key-1")), hmac_sha256(b"key-1", &[]));
        assert_ne!(process_secret(), process_secret());
    }

    #[test]
    fn canonical_json_sorts_keys_and_writes_integral_floats_as_integers() {
        let value = serde_json::json!({ "b": [1.0, 1.5, 2], "a": { "y": null, "x": "s" }, "c": 1e300 });
        let mut out = Vec::new();
        write_canonical(&value, &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), r#"{"a":{"x":"s","y":null},"b":[1,1.5,2],"c":1e+300}"#);
    }
}
