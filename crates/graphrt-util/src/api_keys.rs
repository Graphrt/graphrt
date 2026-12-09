//! Named API keys kept as SHA-256 digests, the format of `GRAPHRT_API_KEYS`.
//!
//! A deployment on a platform with a small environment (an AWS Lambda
//! function) holds one entry per key, `name:<64 hex digits>`, joined with
//! commas. The key itself is shown once when it is made and never stored, so
//! reading the environment gives nothing a caller could present. Keys are 256
//! bits of randomness, so a plain digest is enough (no salt or stretching).

use std::fmt;

use crate::constant_time_eq;
use crate::digest::sha256_hex;

/// Environment variable holding the named keys (`name:digest,name:digest`).
pub const API_KEYS_ENV: &str = "GRAPHRT_API_KEYS";
/// Environment variable holding a random secret that signs what the server
/// hands out (chat guest sessions, run snapshots) when no plain API key exists.
pub const SIGNING_KEY_ENV: &str = "GRAPHRT_SIGNING_KEY";
/// Longest key name.
pub const MAX_NAME_LEN: usize = 32;

/// Why a key list or a key name was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiKeyError {
    /// The name is empty, too long or has characters other than `a-z 0-9 _ -`.
    InvalidName(String),
    /// A key with this name exists.
    Duplicate(String),
    /// An entry of the stored list is not `name:<64 hex digits>`.
    Malformed(String),
}

impl fmt::Display for ApiKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(name) => write!(
                f,
                "API key name {name:?} must be 1-{MAX_NAME_LEN} characters: lowercase letters, digits, `_` or `-`, \
                 starting with a letter or digit"
            ),
            Self::Duplicate(name) => write!(f, "an API key named {name:?} exists already"),
            Self::Malformed(entry) => write!(f, "{API_KEYS_ENV} has a malformed entry near {entry:?}"),
        }
    }
}

impl std::error::Error for ApiKeyError {}

/// Whether `name` may name a key.
#[must_use]
pub fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= MAX_NAME_LEN
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// The digest stored for `key`.
#[must_use]
pub fn digest(key: &str) -> String {
    sha256_hex(key.as_bytes())
}

/// The named keys of a deployment, by name.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ApiKeyRing {
    /// Sorted by name.
    entries: Vec<(String, String)>,
}

impl fmt::Debug for ApiKeyRing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiKeyRing").field("names", &self.names().collect::<Vec<_>>()).finish()
    }
}

impl ApiKeyRing {
    /// Reads the stored list; an empty text is an empty ring.
    ///
    /// @throws ApiKeyError - an entry that is not `name:<64 hex digits>`
    pub fn parse(value: &str) -> Result<Self, ApiKeyError> {
        let mut ring = Self::default();
        for entry in value.split(',').map(str::trim).filter(|entry| !entry.is_empty()) {
            let malformed = || ApiKeyError::Malformed(entry.chars().take(12).collect());
            let (name, hash) = entry.split_once(':').ok_or_else(malformed)?;
            if !valid_name(name) {
                return Err(ApiKeyError::InvalidName(name.to_owned()));
            }
            if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
                return Err(malformed());
            }
            if ring.contains(name) {
                return Err(ApiKeyError::Duplicate(name.to_owned()));
            }
            ring.entries.push((name.to_owned(), hash.to_owned()));
        }
        ring.entries.sort();
        Ok(ring)
    }

    /// The stored form, entries sorted by name.
    #[must_use]
    pub fn encode(&self) -> String {
        self.entries.iter().map(|(name, hash)| format!("{name}:{hash}")).collect::<Vec<_>>().join(",")
    }

    /// Length of [`ApiKeyRing::encode`] plus one more key, for budgeting an environment.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        self.entries.iter().map(|(name, _)| name.len() + 65).sum::<usize>() + self.entries.len().saturating_sub(1)
    }

    /// The names, sorted.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(name, _)| name.as_str())
    }

    /// Number of keys.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether there is no key.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether a key is called `name`.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.entries.iter().any(|(existing, _)| existing == name)
    }

    /// Adds `key` under `name`.
    ///
    /// @throws ApiKeyError - an invalid or taken name
    pub fn insert(&mut self, name: &str, key: &str) -> Result<(), ApiKeyError> {
        if !valid_name(name) {
            return Err(ApiKeyError::InvalidName(name.to_owned()));
        }
        if self.contains(name) {
            return Err(ApiKeyError::Duplicate(name.to_owned()));
        }
        self.put(name, key);
        Ok(())
    }

    /// Sets `key` under `name`, replacing an earlier key of that name.
    ///
    /// @throws ApiKeyError - an invalid name
    pub fn replace(&mut self, name: &str, key: &str) -> Result<(), ApiKeyError> {
        if !valid_name(name) {
            return Err(ApiKeyError::InvalidName(name.to_owned()));
        }
        self.entries.retain(|(existing, _)| existing != name);
        self.put(name, key);
        Ok(())
    }

    fn put(&mut self, name: &str, key: &str) {
        self.entries.push((name.to_owned(), digest(key)));
        self.entries.sort();
    }

    /// Removes the key called `name`; `false` when there is none.
    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|(existing, _)| existing != name);
        self.entries.len() != before
    }

    /// The name of the key that `provided` is, comparing every entry in constant time.
    #[must_use]
    pub fn matches(&self, provided: &str) -> Option<&str> {
        if provided.is_empty() {
            return None;
        }
        let hash = digest(provided);
        self.entries.iter().fold(None, |found, (name, stored)| {
            let equal = constant_time_eq(hash.as_bytes(), stored.as_bytes());
            found.or(equal.then_some(name.as_str()))
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_ring_round_trips_and_matches_by_digest() {
        let mut ring = ApiKeyRing::default();
        ring.insert("web", "grk_one").unwrap();
        ring.insert("ci", "grk_two").unwrap();
        let text = ring.encode();
        assert!(text.starts_with("ci:") && text.contains(",web:"), "{text}");
        assert!(!text.contains("grk_"), "the key itself is never stored");
        let again = ApiKeyRing::parse(&text).unwrap();
        assert_eq!(again, ring);
        assert_eq!(again.matches("grk_two"), Some("ci"));
        assert_eq!(again.matches("grk_one"), Some("web"));
        assert_eq!(again.matches("grk_three"), None);
        assert_eq!(again.matches(""), None);
        assert_eq!(ring.encode().len(), ring.encoded_len());
    }

    #[test]
    fn revoking_leaves_the_other_keys_working() {
        let mut ring = ApiKeyRing::default();
        ring.insert("a", "k1").unwrap();
        ring.insert("b", "k2").unwrap();
        assert!(ring.remove("a"));
        assert!(!ring.remove("a"));
        assert_eq!(ring.matches("k1"), None);
        assert_eq!(ring.matches("k2"), Some("b"));
    }

    #[test]
    fn names_and_lists_are_checked() {
        let mut ring = ApiKeyRing::default();
        for bad in ["", "Web", "a b", "-x", "a:b", "a,b", &"x".repeat(33)] {
            assert_eq!(ring.insert(bad, "k"), Err(ApiKeyError::InvalidName(bad.to_owned())), "{bad}");
        }
        ring.insert("web", "k").unwrap();
        assert_eq!(ring.insert("web", "other"), Err(ApiKeyError::Duplicate("web".to_owned())));
        ring.replace("web", "other").unwrap();
        assert_eq!(ring.matches("other"), Some("web"));
        assert_eq!(ring.matches("k"), None);
        for bad in ["web", "web:abc", "web:ZZ", &format!("web:{}", "g".repeat(64))] {
            assert!(ApiKeyRing::parse(bad).is_err(), "{bad}");
        }
        let same = format!("web:{0},web:{0}", digest("k"));
        assert_eq!(ApiKeyRing::parse(&same), Err(ApiKeyError::Duplicate("web".to_owned())));
        assert!(ApiKeyRing::parse("").unwrap().is_empty());
    }
}
