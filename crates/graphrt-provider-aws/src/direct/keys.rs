//! The API keys and the Secrets Manager references of a function, kept in its
//! environment (Lambda's 4 KB for names and values together).
//!
//! - `GRAPHRT_API_KEYS` holds one `name:digest` entry per key, about 80 bytes
//!   each, so a deployment can have many keys, each revoked alone. A key is
//!   shown once when it is made and never stored.
//! - `GRAPHRT_API_KEY` is the single plain key of deployments made before
//!   named keys. It stays valid until it is rotated or revoked (as `default`).
//! - `GRAPHRT_SIGNING_KEY` is a random secret the server signs chat sessions
//!   and run snapshots with when it has no plain key.
//! - `GRAPHRT_SECRET_REFS` holds `NAME=arn` entries for secrets read from
//!   Secrets Manager when the server starts: the environment has the
//!   reference, never the value.

use std::collections::BTreeMap;

use graphrt_util::api_keys::{API_KEYS_ENV, ApiKeyError, ApiKeyRing, SIGNING_KEY_ENV};
use graphrt_util::secret_refs::{SECRET_REFS_ENV, SecretRef, decode, encode};
use serde::Serialize;

use super::{API_KEY_ENV, DirectError, ErrorCode};

/// Name the first key of a deployment, and the one `--rotate-api-key` replaces, goes by.
pub const DEFAULT_KEY_NAME: &str = "default";
/// Most named keys one function holds (each takes about 80 of Lambda's 4096 bytes).
pub const MAX_KEYS: usize = 20;

/// Environment variables the deployer manages: not set as `--secret`.
pub(super) const RESERVED: [&str; 3] = [API_KEYS_ENV, SIGNING_KEY_ENV, SECRET_REFS_ENV];

/// One key of a deployment, as listed (never the key itself).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ApiKeyInfo {
    pub name: String,
    /// The plain key of a deployment made before named keys.
    pub legacy: bool,
}

fn ring_of(secrets: &BTreeMap<String, String>) -> Result<ApiKeyRing, DirectError> {
    let text = secrets.get(API_KEYS_ENV).map_or("", String::as_str);
    ApiKeyRing::parse(text).map_err(|error| DirectError::new(ErrorCode::InvalidInput, error.to_string()))
}

fn store_ring(secrets: &mut BTreeMap<String, String>, ring: &ApiKeyRing) {
    if ring.is_empty() {
        secrets.remove(API_KEYS_ENV);
    } else {
        secrets.insert(API_KEYS_ENV.to_owned(), ring.encode());
    }
}

fn key_error(error: ApiKeyError) -> DirectError {
    DirectError::new(ErrorCode::InvalidInput, error.to_string())
}

fn has_legacy(secrets: &BTreeMap<String, String>) -> bool {
    secrets.get(API_KEY_ENV).is_some_and(|key| !key.is_empty())
}

/// The keys of a function, the plain legacy key first (named `default`).
pub fn list(secrets: &BTreeMap<String, String>) -> Result<Vec<ApiKeyInfo>, DirectError> {
    let ring = ring_of(secrets)?;
    let mut keys = Vec::new();
    if has_legacy(secrets) {
        keys.push(ApiKeyInfo { name: DEFAULT_KEY_NAME.to_owned(), legacy: true });
    }
    keys.extend(ring.names().map(|name| ApiKeyInfo { name: name.to_owned(), legacy: false }));
    Ok(keys)
}

/// A deploy's key: the first one when there is none, or the replacement of
/// `default` when `rotate`. Returns the key to show once.
pub(super) fn for_deploy(
    secrets: &mut BTreeMap<String, String>,
    candidate: &str,
    signing: &str,
    rotate: bool,
) -> Result<Option<String>, DirectError> {
    let mut ring = ring_of(secrets)?;
    if !rotate && (has_legacy(secrets) || !ring.is_empty()) {
        return Ok(None);
    }
    ring.replace(DEFAULT_KEY_NAME, candidate).map_err(key_error)?;
    // The old plain key stops working with the rotation.
    secrets.remove(API_KEY_ENV);
    store_ring(secrets, &ring);
    ensure_signing_key(secrets, signing);
    Ok(Some(candidate.to_owned()))
}

/// Adds the key `name`.
///
/// @throws DirectError (invalid_input) - a bad or taken name, or too many keys
pub(super) fn add(
    secrets: &mut BTreeMap<String, String>,
    name: &str,
    key: &str,
    signing: &str,
) -> Result<(), DirectError> {
    let mut ring = ring_of(secrets)?;
    if name == DEFAULT_KEY_NAME && has_legacy(secrets) {
        return Err(DirectError::invalid(format!(
            "an API key named {DEFAULT_KEY_NAME} exists already: choose another name, or rotate it with --rotate-api-key"
        )));
    }
    if ring.len() + usize::from(has_legacy(secrets)) >= MAX_KEYS {
        return Err(DirectError::invalid(format!(
            "a function holds at most {MAX_KEYS} API keys (Lambda's 4 KB of environment): revoke one first"
        )));
    }
    ring.insert(name, key).map_err(key_error)?;
    store_ring(secrets, &ring);
    ensure_signing_key(secrets, signing);
    Ok(())
}

/// Revokes the key `name`; the others keep working.
///
/// @throws DirectError (not_found) - no key has this name
/// @throws DirectError (invalid_input) - it is the last key
pub(super) fn revoke(secrets: &mut BTreeMap<String, String>, name: &str, signing: &str) -> Result<(), DirectError> {
    let mut ring = ring_of(secrets)?;
    let legacy_named = name == DEFAULT_KEY_NAME && has_legacy(secrets) && !ring.contains(name);
    if !legacy_named && !ring.contains(name) {
        return Err(DirectError::new(
            ErrorCode::NotFound,
            format!("there is no API key named {name:?} (graphrt deploy list-api-keys shows them)"),
        ));
    }
    if ring.len() + usize::from(has_legacy(secrets)) <= 1 {
        return Err(DirectError::invalid(format!(
            "{name:?} is the last API key: a deployment without a key would be open to anyone. Add another key \
             first, or remove the deployment"
        )));
    }
    if legacy_named {
        secrets.remove(API_KEY_ENV);
    } else {
        ring.remove(name);
    }
    store_ring(secrets, &ring);
    ensure_signing_key(secrets, signing);
    Ok(())
}

fn ensure_signing_key(secrets: &mut BTreeMap<String, String>, signing: &str) {
    secrets.entry(SIGNING_KEY_ENV.to_owned()).or_insert_with(|| signing.to_owned());
}

/// The references of a function.
pub fn references(secrets: &BTreeMap<String, String>) -> Result<Vec<SecretRef>, DirectError> {
    decode(secrets.get(SECRET_REFS_ENV).map_or("", String::as_str)).map_err(DirectError::invalid)
}

/// Applies a deploy's secrets: a reference replaces a plain secret or a
/// reference of the same name, and `plain` (just set) replaces a reference.
pub(super) fn apply_references(
    secrets: &mut BTreeMap<String, String>,
    plain: &BTreeMap<String, String>,
    new: &[SecretRef],
) -> Result<Vec<SecretRef>, DirectError> {
    let mut current = references(secrets)?;
    current.retain(|reference| !plain.contains_key(&reference.name) && !new.iter().any(|n| n.name == reference.name));
    for reference in new {
        secrets.remove(&reference.name);
        current.push(reference.clone());
    }
    current.sort_by(|a, b| a.name.cmp(&b.name));
    if current.is_empty() {
        secrets.remove(SECRET_REFS_ENV);
    } else {
        secrets.insert(SECRET_REFS_ENV.to_owned(), encode(&current));
    }
    Ok(current)
}

/// The IAM policy that lets the function's role read exactly these secrets.
pub(super) fn read_policy(references: &[SecretRef]) -> String {
    let mut arns: Vec<&str> = references.iter().map(|reference| reference.arn.as_str()).collect();
    arns.sort_unstable();
    arns.dedup();
    serde_json::json!({
        "Version": "2012-10-17",
        "Statement": [{ "Effect": "Allow", "Action": "secretsmanager:GetSecretValue", "Resource": arns }],
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const ARN: &str = "arn:aws:secretsmanager:ap-southeast-1:123456789012:secret:app-AbCdEf";

    fn names(secrets: &BTreeMap<String, String>) -> Vec<String> {
        list(secrets).unwrap().into_iter().map(|key| key.name).collect()
    }

    #[test]
    fn the_first_deploy_makes_a_hashed_default_key_and_never_stores_it() {
        let mut secrets = BTreeMap::new();
        assert_eq!(for_deploy(&mut secrets, "grk_first", "sign1", false).unwrap().as_deref(), Some("grk_first"));
        assert!(!secrets.contains_key(API_KEY_ENV));
        assert!(!secrets.values().any(|value| value.contains("grk_first")));
        assert_eq!(secrets.get(SIGNING_KEY_ENV).map(String::as_str), Some("sign1"));
        assert_eq!(names(&secrets), ["default"]);
        // A later deploy keeps it, rotating replaces only `default`.
        assert_eq!(for_deploy(&mut secrets, "grk_next", "sign2", false).unwrap(), None);
        add(&mut secrets, "ci", "grk_ci", "sign3").unwrap();
        assert_eq!(for_deploy(&mut secrets, "grk_new", "sign4", true).unwrap().as_deref(), Some("grk_new"));
        let ring = ring_of(&secrets).unwrap();
        assert_eq!(ring.matches("grk_new"), Some("default"));
        assert_eq!(ring.matches("grk_first"), None);
        assert_eq!(ring.matches("grk_ci"), Some("ci"));
        assert_eq!(secrets.get(SIGNING_KEY_ENV).map(String::as_str), Some("sign1"), "the signing key stays");
    }

    #[test]
    fn an_older_deployment_keeps_its_plain_key_until_it_is_rotated_or_revoked() {
        let mut secrets = BTreeMap::from([(API_KEY_ENV.to_owned(), "grk_old".to_owned())]);
        assert_eq!(for_deploy(&mut secrets, "grk_x", "s", false).unwrap(), None);
        assert_eq!(secrets.get(API_KEY_ENV).map(String::as_str), Some("grk_old"));
        add(&mut secrets, "web", "grk_web", "s").unwrap();
        assert_eq!(names(&secrets), ["default", "web"]);
        assert!(list(&secrets).unwrap()[0].legacy);
        assert!(add(&mut secrets, "default", "k", "s").is_err());
        // Revoking `default` drops the plain key, the named key stays.
        revoke(&mut secrets, "default", "s").unwrap();
        assert!(!secrets.contains_key(API_KEY_ENV));
        assert_eq!(names(&secrets), ["web"]);
        // Rotating a legacy deployment moves it to a hashed `default`.
        let mut again = BTreeMap::from([(API_KEY_ENV.to_owned(), "grk_old".to_owned())]);
        for_deploy(&mut again, "grk_new", "s", true).unwrap();
        assert!(!again.contains_key(API_KEY_ENV));
        assert_eq!(names(&again), ["default"]);
    }

    #[test]
    fn the_last_key_and_unknown_names_are_refused() {
        let mut secrets = BTreeMap::new();
        for_deploy(&mut secrets, "grk_a", "s", false).unwrap();
        assert!(revoke(&mut secrets, "default", "s").unwrap_err().message.contains("last API key"));
        assert_eq!(revoke(&mut secrets, "nope", "s").unwrap_err().code, ErrorCode::NotFound);
        add(&mut secrets, "b", "grk_b", "s").unwrap();
        assert!(add(&mut secrets, "b", "grk_b2", "s").is_err());
        revoke(&mut secrets, "default", "s").unwrap();
        assert_eq!(names(&secrets), ["b"]);
    }

    #[test]
    fn many_keys_fit_the_environment_and_one_more_does_not() {
        let mut secrets = BTreeMap::new();
        for_deploy(&mut secrets, "grk_a", "s", false).unwrap();
        for index in 1..MAX_KEYS {
            add(&mut secrets, &format!("key-{index:02}-xxxxxxxxxxxxxxxxxxxx"), "k", "s").unwrap();
        }
        assert!(add(&mut secrets, "one-more", "k", "s").unwrap_err().message.contains("at most"));
        let bytes: usize = secrets.iter().map(|(key, value)| key.len() + value.len()).sum();
        assert!(bytes < 2_800, "{bytes} bytes");
    }

    #[test]
    fn references_replace_plain_secrets_and_each_other() {
        let reference = |name: &str| SecretRef::parse(&format!("{name}={ARN}")).unwrap();
        let mut secrets = BTreeMap::from([("OPENAI_API_KEY".to_owned(), "sk-plain".to_owned())]);
        let refs = apply_references(&mut secrets, &BTreeMap::new(), &[reference("OPENAI_API_KEY")]).unwrap();
        assert_eq!(refs.len(), 1);
        assert!(!secrets.contains_key("OPENAI_API_KEY"), "the value is gone from the environment");
        assert!(!secrets.values().any(|value| value.contains("sk-plain")));
        // A later plain --secret of that name replaces the reference.
        let plain = BTreeMap::from([("OPENAI_API_KEY".to_owned(), "sk-new".to_owned())]);
        let mut next = secrets.clone();
        next.extend(plain.clone());
        assert!(apply_references(&mut next, &plain, &[]).unwrap().is_empty());
        assert!(!next.contains_key(SECRET_REFS_ENV));
        // Redeploying with no flag keeps the reference.
        let kept = apply_references(&mut secrets, &BTreeMap::new(), &[]).unwrap();
        assert_eq!(kept, [reference("OPENAI_API_KEY")]);
        assert!(read_policy(&kept).contains("secretsmanager:GetSecretValue"));
    }
}
