//! Several API keys for one server (feature `named-api-keys`).
//!
//! `GRAPHRT_API_KEYS` holds `name:digest` entries (see
//! [`graphrt_util::api_keys`]). A request is admitted when its bearer token is
//! one of those keys, or the plain key of `GRAPHRT_API_KEY` when there is one
//! (deployments made before named keys). When no plain key exists the server
//! takes the random `GRAPHRT_SIGNING_KEY` instead for what it signs (chat
//! guest sessions, run snapshots); that value is never accepted as a key.

use graphrt_util::api_keys::{API_KEYS_ENV, ApiKeyRing, SIGNING_KEY_ENV};

use crate::error::CliError;

/// The named keys of a running server.
#[derive(Debug)]
pub(crate) struct NamedKeys {
    ring: ApiKeyRing,
    /// The plain key of `GRAPHRT_API_KEY` is also a key.
    plain_accepted: bool,
}

impl NamedKeys {
    /// Whether `provided` is a key of this server. `plain` is the server's
    /// own `api_key` (the plain key, or the signing key without one).
    pub(crate) fn admits(&self, provided: &str, plain: &str) -> bool {
        (self.plain_accepted && super::constant_time_eq(provided.as_bytes(), plain.as_bytes()))
            | self.ring.matches(provided).is_some()
    }
}

/// The server's `api_key` and its named keys, from the environment.
///
/// @param plain - `GRAPHRT_API_KEY` (or the variable `--api-key-env` names)
/// @param lookup - a variable of the process environment or of `--env-file`
/// @returns The value the server derives its signatures from (`None`: no key at all), and the named keys.
/// @throws CliError (usage) - a malformed key list, or named keys without a signing key
pub(super) fn from_env(
    plain: Option<String>,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<(Option<String>, Option<NamedKeys>), CliError> {
    let text = lookup(API_KEYS_ENV).unwrap_or_default();
    let ring = ApiKeyRing::parse(&text).map_err(|error| CliError::usage(error.to_string()))?;
    if ring.is_empty() {
        return Ok((plain, None));
    }
    let signing = lookup(SIGNING_KEY_ENV).map(|key| key.trim().to_owned()).filter(|key| !key.is_empty());
    let plain_accepted = plain.is_some();
    let Some(derived) = plain.or(signing) else {
        return Err(CliError::usage(format!(
            "${API_KEYS_ENV} needs ${SIGNING_KEY_ENV} (a long random value) too: it signs the chat sessions and \
             run snapshots the server hands out"
        )));
    };
    Ok((Some(derived), Some(NamedKeys { ring, plain_accepted })))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        move |name| pairs.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone())
    }

    fn ring_text() -> String {
        let mut ring = ApiKeyRing::default();
        ring.insert("web", "grk_web").unwrap();
        ring.insert("ci", "grk_ci").unwrap();
        ring.encode()
    }

    #[test]
    fn without_named_keys_nothing_changes() {
        let (key, named) = from_env(Some("plain".into()), env(&[])).unwrap();
        assert_eq!(key.as_deref(), Some("plain"));
        assert!(named.is_none());
        assert_eq!(from_env(None, env(&[])).unwrap().0, None);
    }

    #[test]
    fn named_keys_admit_each_key_and_not_the_signing_key() {
        let text = ring_text();
        let (key, named) = from_env(None, env(&[(API_KEYS_ENV, &text), (SIGNING_KEY_ENV, "signing-secret")])).unwrap();
        let (key, named) = (key.unwrap(), named.unwrap());
        assert_eq!(key, "signing-secret");
        assert!(named.admits("grk_web", &key));
        assert!(named.admits("grk_ci", &key));
        assert!(!named.admits("grk_other", &key));
        assert!(!named.admits("signing-secret", &key), "the signing key is not an API key");
        assert!(!named.admits("", &key));
    }

    #[test]
    fn a_plain_key_keeps_working_next_to_the_named_ones() {
        let text = ring_text();
        let (key, named) = from_env(Some("old".into()), env(&[(API_KEYS_ENV, &text)])).unwrap();
        let (key, named) = (key.unwrap(), named.unwrap());
        assert_eq!(key, "old");
        assert!(named.admits("old", &key));
        assert!(named.admits("grk_ci", &key));
    }

    #[test]
    fn named_keys_without_a_signing_key_are_refused() {
        let text = ring_text();
        assert!(from_env(None, env(&[(API_KEYS_ENV, &text)])).unwrap_err().message.contains(SIGNING_KEY_ENV));
        assert!(from_env(None, env(&[(API_KEYS_ENV, "bad entry")])).is_err());
    }
}
