//! Signed documents of the plugin marketplace (plugins.graphrt.com).
//!
//! The graphrt-plugins release workflow signs, with the catalog release key:
//!
//! - one **release statement** (`graphrt.release/1`) per plugin or skill
//!   version: that version's `index-v2.json` entry plus its kind, name,
//!   version, channel and publication time. Trusted comment
//!   `graphrt release <kind> <name>@<version> sha256=<sha256 of the bytes>`.
//! - one **head** (`graphrt.head/1`) for the whole marketplace: the sha256 of
//!   every valid statement, the `stable` / `beta` pointer of each name, what
//!   is yanked or deprecated, a `seq` that only grows and an `expires_at`.
//!   Trusted comment `graphrt head seq=<seq> sha256=<sha256 of the bytes>`.
//!
//! The marketplace server only stores them, so a reader trusts the keys, not
//! the server: [`verify_head`] checks the signature, the trusted comment,
//! that the head has not expired and that its `seq` is not lower than the
//! highest one the reader has accepted before (rollback). [`verify_statement`]
//! then checks a statement's signature and that the head pins exactly these
//! bytes for that name and version. [`select_version`] picks what to install:
//! a pinned version, else the channel's pointer, never a yanked one unless
//! asked for.
//!
//! Like [`crate::catalog_signature`], this does no I/O: the `graphrt` CLI and
//! the desktop app fetch the documents and keep the highest `seq` their own way
//! and share the checks.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::catalog_signature::{CatalogKeys, CatalogSignatureError};

/// `schema` of a head.
pub const HEAD_SCHEMA: &str = "graphrt.head/1";
/// `schema` of a release statement.
pub const RELEASE_STATEMENT_SCHEMA: &str = "graphrt.release/1";
/// Default marketplace (its API is under `/v1`).
pub const DEFAULT_MARKETPLACE_URL: &str = "https://plugins.graphrt.com";
/// Largest signed head a reader should accept.
pub const MAX_HEAD_BYTES: usize = 4 * 1024 * 1024;
/// Largest signed statement a reader should accept.
pub const MAX_STATEMENT_BYTES: usize = 256 * 1024;

/// The head as the API returns it (`GET /v1/head`): the exact signed text and
/// its minisign signature.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SignedHead {
    pub head: String,
    pub signature: String,
}

/// A statement as the API returns it: the exact signed text and its signature.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SignedStatement {
    pub statement: String,
    pub signature: String,
}

/// Plugin or skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReleaseKind {
    Plugin,
    Skill,
}

impl ReleaseKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ReleaseKind::Plugin => "plugin",
            ReleaseKind::Skill => "skill",
        }
    }
}

/// Release channel. A semver pre-release (`1.3.0-beta.1`) is `beta`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    #[default]
    Stable,
    Beta,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Beta => "beta",
        }
    }

    /// `stable` or `beta`.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "stable" => Some(Channel::Stable),
            "beta" => Some(Channel::Beta),
            _ => None,
        }
    }
}

/// `graphrt.head/1`.
#[derive(Debug, Clone, Deserialize)]
pub struct Head {
    pub schema: String,
    pub seq: u64,
    pub generated_at: String,
    pub expires_at: String,
    #[serde(default)]
    pub plugins: BTreeMap<String, HeadEntry>,
    #[serde(default)]
    pub skills: BTreeMap<String, HeadEntry>,
}

impl Head {
    /// The entries of one kind.
    pub fn section(&self, kind: ReleaseKind) -> &BTreeMap<String, HeadEntry> {
        match kind {
            ReleaseKind::Plugin => &self.plugins,
            ReleaseKind::Skill => &self.skills,
        }
    }

    /// One name's entry.
    pub fn entry(&self, kind: ReleaseKind, name: &str) -> Option<&HeadEntry> {
        self.section(kind).get(name)
    }
}

/// One name in the head.
#[derive(Debug, Clone, Deserialize)]
pub struct HeadEntry {
    pub stable: Option<String>,
    pub beta: Option<String>,
    /// Version -> sha256 (lower-case hex) of its statement's bytes.
    #[serde(default)]
    pub statements: BTreeMap<String, String>,
    /// Version -> why it was yanked.
    #[serde(default)]
    pub yanked: BTreeMap<String, String>,
    /// Why the plugin is deprecated (a string or an object), or null.
    #[serde(default)]
    pub deprecated: Option<serde_json::Value>,
}

impl HeadEntry {
    /// The pre-release (`beta` pointer) of a name that has no stable version, when it was not yanked: what a person who
    /// asked for the stable one can be told about.
    pub fn prerelease_only(&self) -> Option<&str> {
        match (self.stable.as_deref(), self.beta.as_deref()) {
            (None, Some(beta)) if !self.yanked.contains_key(beta) => Some(beta),
            _ => None,
        }
    }

    /// The version `channel` points at; `beta` falls back to `stable` when
    /// there is no beta.
    pub fn pointer(&self, channel: Channel) -> Option<&str> {
        match channel {
            Channel::Stable => self.stable.as_deref(),
            Channel::Beta => self.beta.as_deref().or(self.stable.as_deref()),
        }
    }
}

/// `graphrt.release/1`. `entry` is the version's `index-v2.json` entry, so
/// hosts read it with the index entry parser they already have.
#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseStatement {
    pub schema: String,
    pub kind: ReleaseKind,
    pub name: String,
    pub version: String,
    pub channel: Channel,
    pub published_at: String,
    pub entry: serde_json::Value,
}

/// A head that verified.
#[derive(Debug, Clone)]
pub struct VerifiedHead {
    pub head: Head,
    /// sha256 of the head bytes.
    pub sha256: String,
    /// The base64 public key that signed it (track the highest `seq` per key
    /// and marketplace).
    pub public_key: String,
}

/// The start of the reason of a yank for malware, as the auto-yank plan writes it (`security:malware: osv MAL-...`).
/// The class is the reason's exact start: the signed head carries `yanked: {version: reason}` and nothing else, so a
/// new field could not be added without changing what old readers parse.
pub const MALWARE_YANK_PREFIX: &str = "security:malware: ";

/// What a yank is: malware (a plugin that must not run), or any other yank (a person's reason, a security issue that
/// is not malware, a bad release).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YankClass {
    /// Any other reason: new installs and updates are refused, an installed copy is warned about.
    Ordinary,
    /// The reason starts with exactly [`MALWARE_YANK_PREFIX`]: no install, and an installed copy is disabled.
    Malware,
}

/// The class of a yank reason: [`YankClass::Malware`] only for the exact start `security:malware: ` (no leading space,
/// no case folding, no Unicode normalisation: a look-alike is an ordinary yank).
///
/// Private on purpose. A class is only meaningful for a reason that comes from a head that verified, so it is read
/// through [`VerifiedHead::yank`] and through [`select_version`], which a caller hands a head it verified.
fn yank_class(reason: &str) -> YankClass {
    if reason.starts_with(MALWARE_YANK_PREFIX) { YankClass::Malware } else { YankClass::Ordinary }
}

/// A version the head yanked, with why and what kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Yank {
    pub reason: String,
    pub class: YankClass,
}

impl VerifiedHead {
    /// The yank of `kind` `name`@`version` in this head, with its class. Only a head that verified (signature, not
    /// expired, `seq` not lower than the highest seen) has this: an unverified document has no class to read.
    #[must_use]
    pub fn yank(&self, kind: ReleaseKind, name: &str, version: &str) -> Option<Yank> {
        let reason = self.head.entry(kind, name)?.yanked.get(version)?;
        Some(Yank { class: yank_class(reason), reason: reason.clone() })
    }
}

/// A statement that verified against a head.
#[derive(Debug, Clone)]
pub struct VerifiedStatement {
    pub statement: ReleaseStatement,
    pub sha256: String,
    /// Why this version was yanked, from the head.
    pub yanked: Option<String>,
}

/// Why a marketplace document is not trusted, or what to install cannot be
/// chosen.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MarketplaceError {
    #[error(transparent)]
    Signature(#[from] CatalogSignatureError),
    #[error("the marketplace {document} is {size} bytes, more than {limit}")]
    TooLarge { document: &'static str, size: usize, limit: usize },
    #[error("the marketplace {document} signature does not bind it (trusted comment `{found}`)")]
    TrustedComment { document: &'static str, found: String },
    #[error("the marketplace {document} cannot be read: {reason}")]
    Malformed { document: &'static str, reason: String },
    #[error("the marketplace head expired at {expires_at}; the marketplace may be stale or frozen")]
    Expired { expires_at: String },
    #[error(
        "the marketplace head has seq {seq}, lower than {highest_seen} already used on this computer: refusing a \
         possible rollback"
    )]
    Rollback { seq: u64, highest_seen: u64 },
    #[error("the marketplace head does not pin {kind} {name}@{version}")]
    NotPinned { kind: &'static str, name: String, version: String },
    #[error("{kind} {name}@{version} was yanked: {reason}")]
    Yanked { kind: &'static str, name: String, version: String, reason: String },
    #[error(
        "{kind} {name}@{version} was yanked as malware ({reason}) and is not installed. `--allow-yanked` does not \
         override that; installing it anyway takes `--allow-malware {name}@{version}`, on your own risk"
    )]
    Malware { kind: &'static str, name: String, version: String, reason: String },
    #[error("the marketplace has no {kind} named `{name}`")]
    UnknownName { kind: &'static str, name: String },
    #[error(
        "{kind} `{name}` has no {channel} version in the marketplace{}",
        prerelease_hint(.name, .prerelease.as_deref())
    )]
    NoVersion {
        kind: &'static str,
        name: String,
        channel: &'static str,
        /// The pre-release the `beta` channel points at, when the plugin has one and `channel` is `stable`.
        prerelease: Option<String>,
    },
}

/// What to add to the "no stable version" error when the plugin has a pre-release: where it is and how to get it.
fn prerelease_hint(name: &str, prerelease: Option<&str>) -> String {
    match prerelease {
        Some(version) => format!(
            ", only the pre-release {version}: install it with `--channel beta`, or by its version (`{name}@{version}`)"
        ),
        None => String::new(),
    }
}

/// Trusted comment of a head's signature.
pub fn head_trusted_comment(seq: u64, sha256: &str) -> String {
    format!("graphrt head seq={seq} sha256={sha256}")
}

/// Trusted comment of a release statement's signature.
pub fn statement_trusted_comment(kind: ReleaseKind, name: &str, version: &str, sha256: &str) -> String {
    format!("graphrt release {} {name}@{version} sha256={sha256}", kind.as_str())
}

fn sha256_hex(bytes: &[u8]) -> String {
    graphrt_util::to_hex(&Sha256::digest(bytes))
}

/// Seconds since the Unix epoch now (0 if the clock is before it).
pub fn now_unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Seconds since the Unix epoch of `YYYY-MM-DDTHH:MM:SS[.fff]Z` (UTC only, as
/// the marketplace writes it).
pub fn parse_utc_seconds(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || !text.ends_with('Z') {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = text.get(range)?;
        if part.bytes().all(|byte| byte.is_ascii_digit()) { part.parse().ok() } else { None }
    };
    let separators_ok = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')]
        .iter()
        .all(|(index, expected)| bytes.get(*index) == Some(expected));
    if !separators_ok {
        return None;
    }
    let fraction = text.get(19..text.len() - 1)?;
    if !(fraction.is_empty() || (fraction.starts_with('.') && fraction[1..].bytes().all(|byte| byte.is_ascii_digit())))
    {
        return None;
    }
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // Days from civil (Howard Hinnant's algorithm).
    let shifted_year = if month <= 2 { year - 1 } else { year };
    let era = shifted_year.div_euclid(400);
    let year_of_era = shifted_year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Verifies a head: signature by one of `keys`, the trusted comment binds
/// these bytes and this `seq`, schema, not expired at `now_unix`, and `seq`
/// not lower than `highest_seen_seq` (the highest seq this reader accepted
/// from this marketplace and key before; `None` the first time).
///
/// # Errors
/// [`MarketplaceError`] naming the first check that failed.
pub fn verify_head(
    keys: &CatalogKeys,
    signed: &SignedHead,
    now_unix: i64,
    highest_seen_seq: Option<u64>,
) -> Result<VerifiedHead, MarketplaceError> {
    let bytes = signed.head.as_bytes();
    if bytes.len() > MAX_HEAD_BYTES {
        return Err(MarketplaceError::TooLarge { document: "head", size: bytes.len(), limit: MAX_HEAD_BYTES });
    }
    let verified = keys.verify(bytes, &signed.signature)?;
    let head: Head = serde_json::from_slice(bytes)
        .map_err(|error| MarketplaceError::Malformed { document: "head", reason: error.to_string() })?;
    let sha256 = sha256_hex(bytes);
    if verified.trusted_comment != head_trusted_comment(head.seq, &sha256) {
        return Err(MarketplaceError::TrustedComment { document: "head", found: verified.trusted_comment });
    }
    if head.schema != HEAD_SCHEMA {
        return Err(MarketplaceError::Malformed { document: "head", reason: format!("schema `{}`", head.schema) });
    }
    let expires = parse_utc_seconds(&head.expires_at).ok_or_else(|| MarketplaceError::Malformed {
        document: "head",
        reason: format!("expires_at `{}` is not a UTC time", head.expires_at),
    })?;
    if expires <= now_unix {
        return Err(MarketplaceError::Expired { expires_at: head.expires_at });
    }
    if let Some(highest_seen) = highest_seen_seq
        && head.seq < highest_seen
    {
        return Err(MarketplaceError::Rollback { seq: head.seq, highest_seen });
    }
    Ok(VerifiedHead { head, sha256, public_key: verified.public_key })
}

/// Verifies a release statement against a verified head: signature by one of
/// `keys`, the trusted comment binds these bytes, name and version, and the
/// head pins exactly these bytes for that kind, name and version.
///
/// # Errors
/// [`MarketplaceError`] naming the first check that failed. A yanked version
/// verifies (its `yanked` is set); refusing it is [`select_version`]'s job.
pub fn verify_statement(
    keys: &CatalogKeys,
    head: &Head,
    signed: &SignedStatement,
) -> Result<VerifiedStatement, MarketplaceError> {
    let bytes = signed.statement.as_bytes();
    if bytes.len() > MAX_STATEMENT_BYTES {
        return Err(MarketplaceError::TooLarge {
            document: "statement",
            size: bytes.len(),
            limit: MAX_STATEMENT_BYTES,
        });
    }
    let verified = keys.verify(bytes, &signed.signature)?;
    let statement: ReleaseStatement = serde_json::from_slice(bytes)
        .map_err(|error| MarketplaceError::Malformed { document: "statement", reason: error.to_string() })?;
    let sha256 = sha256_hex(bytes);
    let expected = statement_trusted_comment(statement.kind, &statement.name, &statement.version, &sha256);
    if verified.trusted_comment != expected {
        return Err(MarketplaceError::TrustedComment { document: "statement", found: verified.trusted_comment });
    }
    if statement.schema != RELEASE_STATEMENT_SCHEMA {
        return Err(MarketplaceError::Malformed {
            document: "statement",
            reason: format!("schema `{}`", statement.schema),
        });
    }
    let entry = head.entry(statement.kind, &statement.name);
    let pinned = entry.and_then(|entry| entry.statements.get(&statement.version));
    if pinned.map(|pin| pin.to_ascii_lowercase()) != Some(sha256.clone()) {
        return Err(MarketplaceError::NotPinned {
            kind: statement.kind.as_str(),
            name: statement.name,
            version: statement.version,
        });
    }
    let yanked = entry.and_then(|entry| entry.yanked.get(&statement.version).cloned());
    Ok(VerifiedStatement { statement, sha256, yanked })
}

/// What a reader is allowed to install past a yank.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AllowYanked<'a> {
    /// A pinned version that was yanked for an ordinary reason (`--allow-yanked`).
    pub yanked: bool,
    /// The one `name@version` that was yanked as malware and is installed anyway (`--allow-malware`). `--allow-yanked`
    /// never reaches it.
    pub malware: Option<&'a str>,
}

/// The version to install: `requested` when given (it must be pinned, and not
/// yanked unless `allow_yanked`), else the channel's pointer (never a yanked
/// one). A version yanked as malware is refused whatever `allow_yanked` says
/// (see [`select_version_allowing`]).
///
/// # Errors
/// [`MarketplaceError::UnknownName`], [`MarketplaceError::NotPinned`],
/// [`MarketplaceError::NoVersion`], [`MarketplaceError::Yanked`] or [`MarketplaceError::Malware`].
pub fn select_version(
    head: &Head,
    kind: ReleaseKind,
    name: &str,
    requested: Option<&str>,
    channel: Channel,
    allow_yanked: bool,
) -> Result<String, MarketplaceError> {
    select_version_allowing(head, kind, name, requested, channel, AllowYanked { yanked: allow_yanked, malware: None })
}

/// [`select_version`] with the two permissions apart: a yank for an ordinary reason is passed by `allow.yanked` for a
/// pinned version, a yank for malware only by `allow.malware` naming exactly this `name@version`, and the channel's
/// pointer is never followed to a yanked version.
///
/// # Errors
/// As [`select_version`].
pub fn select_version_allowing(
    head: &Head,
    kind: ReleaseKind,
    name: &str,
    requested: Option<&str>,
    channel: Channel,
    allow: AllowYanked<'_>,
) -> Result<String, MarketplaceError> {
    let entry = head
        .entry(kind, name)
        .ok_or_else(|| MarketplaceError::UnknownName { kind: kind.as_str(), name: name.to_owned() })?;
    let version = match requested {
        Some(version) => {
            if !entry.statements.contains_key(version) {
                return Err(MarketplaceError::NotPinned {
                    kind: kind.as_str(),
                    name: name.to_owned(),
                    version: version.to_owned(),
                });
            }
            version
        }
        None => entry.pointer(channel).ok_or_else(|| MarketplaceError::NoVersion {
            kind: kind.as_str(),
            name: name.to_owned(),
            channel: channel.as_str(),
            prerelease: (channel == Channel::Stable).then(|| entry.prerelease_only().map(str::to_owned)).flatten(),
        })?,
    };
    if let Some(reason) = entry.yanked.get(version) {
        let pinned = requested.is_some();
        let (kind, name, version, reason) = (kind.as_str(), name.to_owned(), version.to_owned(), reason.clone());
        if yank_class(&reason) == YankClass::Malware {
            let named = format!("{name}@{version}");
            if pinned && allow.malware == Some(named.as_str()) {
                return Ok(version);
            }
            return Err(MarketplaceError::Malware { kind, name, version, reason });
        }
        if !(pinned && allow.yanked) {
            return Err(MarketplaceError::Yanked { kind, name, version, reason });
        }
    }
    Ok(version.to_owned())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use std::io::Cursor;

    use serde_json::json;

    use super::*;

    const NOW: i64 = 1_796_169_600; // 2026-12-02T00:00:00Z

    fn key_pair() -> minisign::KeyPair {
        minisign::KeyPair::generate_unencrypted_keypair().unwrap()
    }

    fn sign(pair: &minisign::KeyPair, bytes: &[u8], comment: &str) -> String {
        minisign::sign(Some(&pair.pk), &pair.sk, Cursor::new(bytes), Some(comment), None).unwrap().into_string()
    }

    fn keys_of(pair: &minisign::KeyPair) -> CatalogKeys {
        CatalogKeys::from_public_keys(&[pair.pk.to_base64()]).unwrap()
    }

    fn statement_text(name: &str, version: &str) -> String {
        let channel = if version.contains('-') { "beta" } else { "stable" };
        format!(
            "{}\n",
            json!({"schema": RELEASE_STATEMENT_SCHEMA, "kind": "plugin", "name": name, "version": version, "channel": channel,
                   "published_at": "2026-12-01T00:00:00Z", "entry": {"name": name, "version": version, "sha256": "ab"}})
        )
    }

    fn signed_statement(pair: &minisign::KeyPair, text: &str, name: &str, version: &str) -> SignedStatement {
        let comment = statement_trusted_comment(ReleaseKind::Plugin, name, version, &sha256_hex(text.as_bytes()));
        SignedStatement { statement: text.to_owned(), signature: sign(pair, text.as_bytes(), &comment) }
    }

    fn head_text(seq: u64, expires_at: &str, pins: &[(&str, &str, &str)], yanked: serde_json::Value) -> String {
        let mut plugins = serde_json::Map::new();
        for (name, version, sha) in pins {
            let entry = plugins.entry((*name).to_owned()).or_insert_with(
                || json!({"stable": null, "beta": null, "statements": {}, "yanked": {}, "deprecated": null}),
            );
            let channel = if version.contains('-') { "beta" } else { "stable" };
            entry[channel] = json!(version);
            entry["statements"][*version] = json!(sha);
        }
        if let Some(object) = yanked.as_object() {
            for (name, versions) in object {
                plugins[name]["yanked"] = versions.clone();
            }
        }
        format!(
            "{}\n",
            json!({"schema": HEAD_SCHEMA, "seq": seq, "generated_at": "2026-12-01T00:00:00Z", "expires_at": expires_at,
                   "plugins": plugins, "skills": {}})
        )
    }

    fn signed_head(pair: &minisign::KeyPair, text: &str, seq: u64) -> SignedHead {
        let comment = head_trusted_comment(seq, &sha256_hex(text.as_bytes()));
        SignedHead { head: text.to_owned(), signature: sign(pair, text.as_bytes(), &comment) }
    }

    #[test]
    fn utc_times_parse() {
        assert_eq!(parse_utc_seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_utc_seconds("2026-12-02T00:00:00Z"), Some(NOW));
        assert_eq!(parse_utc_seconds("2026-12-02T00:00:00.123Z"), Some(NOW));
        assert_eq!(parse_utc_seconds("2000-03-01T00:00:01Z"), Some(951_868_801));
        for bad in ["", "2026-12-02", "2026-12-02T00:00:00+07:00", "2026-13-02T00:00:00Z", "2026-12-02T00:00:00.xZ"] {
            assert_eq!(parse_utc_seconds(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_signed_fresh_head_verifies() {
        let pair = key_pair();
        let text = head_text(5, "2026-12-16T00:00:00Z", &[("duckdb", "0.1.1", "aa")], json!({}));
        let verified = verify_head(&keys_of(&pair), &signed_head(&pair, &text, 5), NOW, Some(5)).unwrap();
        assert_eq!(verified.head.seq, 5);
        assert_eq!(verified.public_key, pair.pk.to_base64());
    }

    #[test]
    fn an_older_seq_is_a_rollback() {
        let pair = key_pair();
        let text = head_text(4, "2026-12-16T00:00:00Z", &[], json!({}));
        let error = verify_head(&keys_of(&pair), &signed_head(&pair, &text, 4), NOW, Some(5)).unwrap_err();
        assert_eq!(error, MarketplaceError::Rollback { seq: 4, highest_seen: 5 });
    }

    #[test]
    fn an_expired_head_is_refused() {
        let pair = key_pair();
        let text = head_text(5, "2026-12-01T23:59:59Z", &[], json!({}));
        let error = verify_head(&keys_of(&pair), &signed_head(&pair, &text, 5), NOW, None).unwrap_err();
        assert!(matches!(error, MarketplaceError::Expired { .. }), "{error}");
    }

    #[test]
    fn a_head_signed_with_another_comment_or_key_is_refused() {
        let (pair, other) = (key_pair(), key_pair());
        let text = head_text(5, "2026-12-16T00:00:00Z", &[], json!({}));
        // An index signature (or any other comment) cannot be replayed as a head.
        let replayed =
            SignedHead { head: text.clone(), signature: sign(&pair, text.as_bytes(), "graphrt-plugins index-v2.json") };
        assert!(matches!(
            verify_head(&keys_of(&pair), &replayed, NOW, None),
            Err(MarketplaceError::TrustedComment { .. })
        ));
        // The comment claims another seq than the document.
        let wrong_seq = SignedHead {
            head: text.clone(),
            signature: sign(&pair, text.as_bytes(), &head_trusted_comment(6, &sha256_hex(text.as_bytes()))),
        };
        assert!(matches!(
            verify_head(&keys_of(&pair), &wrong_seq, NOW, None),
            Err(MarketplaceError::TrustedComment { .. })
        ));
        assert!(matches!(
            verify_head(&keys_of(&pair), &signed_head(&other, &text, 5), NOW, None),
            Err(MarketplaceError::Signature(CatalogSignatureError::UntrustedKey))
        ));
    }

    #[test]
    fn a_statement_verifies_only_when_the_head_pins_its_bytes() {
        let pair = key_pair();
        let text = statement_text("duckdb", "0.1.1");
        let sha = sha256_hex(text.as_bytes());
        let head: Head =
            serde_json::from_str(&head_text(1, "2026-12-16T00:00:00Z", &[("duckdb", "0.1.1", &sha)], json!({})))
                .unwrap();
        let verified =
            verify_statement(&keys_of(&pair), &head, &signed_statement(&pair, &text, "duckdb", "0.1.1")).unwrap();
        assert_eq!(verified.statement.name, "duckdb");
        assert_eq!(verified.yanked, None);

        // Validly signed, but not the bytes the head pins (an old or other statement).
        let other_text = statement_text("duckdb", "0.1.0");
        let error = verify_statement(&keys_of(&pair), &head, &signed_statement(&pair, &other_text, "duckdb", "0.1.0"))
            .unwrap_err();
        assert!(matches!(error, MarketplaceError::NotPinned { .. }), "{error}");
    }

    #[test]
    fn a_statement_signature_cannot_be_moved_to_another_name() {
        let pair = key_pair();
        let text = statement_text("evil", "1.0.0");
        let sha = sha256_hex(text.as_bytes());
        let head: Head =
            serde_json::from_str(&head_text(1, "2026-12-16T00:00:00Z", &[("good", "1.0.0", &sha)], json!({}))).unwrap();
        let comment_for_good = statement_trusted_comment(ReleaseKind::Plugin, "good", "1.0.0", &sha);
        let signed =
            SignedStatement { statement: text.clone(), signature: sign(&pair, text.as_bytes(), &comment_for_good) };
        assert!(matches!(
            verify_statement(&keys_of(&pair), &head, &signed),
            Err(MarketplaceError::TrustedComment { .. })
        ));
        let honest = signed_statement(&pair, &text, "evil", "1.0.0");
        assert!(matches!(verify_statement(&keys_of(&pair), &head, &honest), Err(MarketplaceError::NotPinned { .. })));
    }

    fn selection_head() -> Head {
        serde_json::from_str(&head_text(
            1,
            "2026-12-16T00:00:00Z",
            &[("a", "1.0.0", "x"), ("a", "1.1.0", "y"), ("a", "2.0.0-beta.1", "z"), ("b", "0.1.0", "w")],
            json!({"a": {"1.0.0": "data loss"}, "b": {"0.1.0": "broken"}}),
        ))
        .unwrap()
    }

    #[test]
    fn selection_follows_channels_and_pins() {
        let head = selection_head();
        assert_eq!(select_version(&head, ReleaseKind::Plugin, "a", None, Channel::Stable, false).unwrap(), "1.1.0");
        assert_eq!(
            select_version(&head, ReleaseKind::Plugin, "a", None, Channel::Beta, false).unwrap(),
            "2.0.0-beta.1"
        );
        assert_eq!(
            select_version(&head, ReleaseKind::Plugin, "a", Some("1.1.0"), Channel::Stable, false).unwrap(),
            "1.1.0"
        );
        assert!(matches!(
            select_version(&head, ReleaseKind::Plugin, "a", Some("9.9.9"), Channel::Stable, false),
            Err(MarketplaceError::NotPinned { .. })
        ));
        assert!(matches!(
            select_version(&head, ReleaseKind::Plugin, "zzz", None, Channel::Stable, false),
            Err(MarketplaceError::UnknownName { .. })
        ));
        assert!(matches!(
            select_version(&head, ReleaseKind::Skill, "a", None, Channel::Stable, false),
            Err(MarketplaceError::UnknownName { .. })
        ));
    }

    fn prerelease_head() -> Head {
        serde_json::from_str(&head_text(
            1,
            "2026-12-16T00:00:00Z",
            &[
                ("early", "0.3.0-beta.1", "p"),
                ("early", "0.3.0-beta.2", "q"),
                ("broken", "0.1.0-beta.1", "r"),
                ("steady", "1.0.0", "s"),
            ],
            json!({"broken": {"0.1.0-beta.1": "crashes"}}),
        ))
        .unwrap()
    }

    #[test]
    fn a_plugin_with_only_pre_releases_says_which_one_and_how_to_install_it() {
        let head = prerelease_head();
        let error = select_version(&head, ReleaseKind::Plugin, "early", None, Channel::Stable, false).unwrap_err();
        let text = error.to_string();
        assert_eq!(
            text,
            "plugin `early` has no stable version in the marketplace, only the pre-release 0.3.0-beta.2: install it \
             with `--channel beta`, or by its version (`early@0.3.0-beta.2`)"
        );
        // What the message says to do works.
        assert_eq!(
            select_version(&head, ReleaseKind::Plugin, "early", None, Channel::Beta, false).unwrap(),
            "0.3.0-beta.2"
        );
        assert_eq!(
            select_version(&head, ReleaseKind::Plugin, "early", Some("0.3.0-beta.2"), Channel::Stable, false).unwrap(),
            "0.3.0-beta.2"
        );
    }

    #[test]
    fn a_yanked_pre_release_is_not_offered_and_a_plugin_with_a_stable_version_has_no_hint() {
        let head = prerelease_head();
        let error = select_version(&head, ReleaseKind::Plugin, "broken", None, Channel::Stable, false).unwrap_err();
        assert!(matches!(&error, MarketplaceError::NoVersion { prerelease: None, .. }), "{error:?}");
        assert_eq!(error.to_string(), "plugin `broken` has no stable version in the marketplace");
        assert!(head.entry(ReleaseKind::Plugin, "steady").and_then(HeadEntry::prerelease_only).is_none());
        assert_eq!(head.entry(ReleaseKind::Plugin, "early").and_then(HeadEntry::prerelease_only), Some("0.3.0-beta.2"));
    }

    #[test]
    fn yanked_versions_need_an_explicit_pin_and_permission() {
        let head = selection_head();
        assert!(matches!(
            select_version(&head, ReleaseKind::Plugin, "a", Some("1.0.0"), Channel::Stable, false),
            Err(MarketplaceError::Yanked { .. })
        ));
        assert_eq!(
            select_version(&head, ReleaseKind::Plugin, "a", Some("1.0.0"), Channel::Stable, true).unwrap(),
            "1.0.0"
        );
        // A channel pointer at a yanked version is never followed, even with permission.
        assert!(matches!(
            select_version(&head, ReleaseKind::Plugin, "b", None, Channel::Stable, true),
            Err(MarketplaceError::Yanked { .. })
        ));
    }

    #[test]
    fn oversized_documents_are_refused_before_parsing() {
        let keys = keys_of(&key_pair());
        let huge = SignedHead { head: " ".repeat(MAX_HEAD_BYTES + 1), signature: String::new() };
        assert!(matches!(verify_head(&keys, &huge, NOW, None), Err(MarketplaceError::TooLarge { .. })));
    }

    // ---- the class of a yank (G7) and disabling an installed plugin (G8) of the auto-yank plan ----

    const MALWARE: &str = "security:malware: osv MAL-2026-1234 in left-padd@1.0.1";

    /// A head of the key `pair` that pins `acme@1.2.0` and `acme@1.3.0` and yanks `1.2.0` with `reason`.
    fn yanking(pair: &minisign::KeyPair, seq: u64, expires_at: &str, reason: &str) -> SignedHead {
        let text = head_text(
            seq,
            expires_at,
            &[("acme", "1.2.0", "aa"), ("acme", "1.3.0", "bb")],
            json!({"acme": {"1.2.0": reason}}),
        );
        signed_head(pair, &text, seq)
    }

    fn verified(
        pair: &minisign::KeyPair,
        signed: &SignedHead,
        seen: Option<u64>,
    ) -> Result<VerifiedHead, MarketplaceError> {
        verify_head(&keys_of(pair), signed, NOW, seen)
    }

    #[test]
    fn only_the_exact_prefix_is_malware() {
        let pair = key_pair();
        let class_of = |reason: &str| {
            let head = verified(&pair, &yanking(&pair, 5, "2026-12-16T00:00:00Z", reason), None).unwrap();
            head.yank(ReleaseKind::Plugin, "acme", "1.2.0").unwrap().class
        };
        assert_eq!(class_of(MALWARE), YankClass::Malware);
        assert_eq!(class_of("security:malware: x"), YankClass::Malware);
        for lookalike in [
            " security:malware: x",
            "\tsecurity:malware: x",
            "Security:malware: x",
            "SECURITY:MALWARE: x",
            "security:malware:x",
            "security:malware:",
            "security:malware : x",
            "security :malware: x",
            "security:other: x",
            "security: malware: x",
            "security\u{ff1a}malware: x",
            "s\u{435}curity:malware: x",
            "security:malware\u{ff1a} x",
            "security:malware:\u{a0}x",
            "\u{feff}security:malware: x",
            "security\u{200b}:malware: x",
            "some text security:malware: x",
            "malware",
            "",
            "data loss",
        ] {
            assert_eq!(class_of(lookalike), YankClass::Ordinary, "{lookalike:?}");
        }
        // A version that is not yanked has no yank, and another version of the plugin is not the one yanked.
        let head = verified(&pair, &yanking(&pair, 5, "2026-12-16T00:00:00Z", MALWARE), None).unwrap();
        assert!(head.yank(ReleaseKind::Plugin, "acme", "1.3.0").is_none());
        assert!(head.yank(ReleaseKind::Plugin, "other", "1.2.0").is_none());
        assert!(head.yank(ReleaseKind::Skill, "acme", "1.2.0").is_none());
    }

    #[test]
    fn a_forged_expired_or_rolled_back_head_has_no_yank_to_read() {
        let pair = key_pair();
        let other = key_pair();
        // Signed by a key that is not trusted.
        let forged = yanking(&other, 5, "2026-12-16T00:00:00Z", MALWARE);
        assert!(matches!(verified(&pair, &forged, None), Err(MarketplaceError::Signature(_))));
        // The reason changed after it was signed.
        let signed = yanking(&pair, 5, "2026-12-16T00:00:00Z", "data loss");
        let tampered =
            SignedHead { head: signed.head.replace("data loss", MALWARE), signature: signed.signature.clone() };
        assert!(verified(&pair, &tampered, None).is_err());
        // A signature of another head moved onto this text.
        let moved =
            SignedHead { head: yanking(&pair, 6, "2026-12-16T00:00:00Z", MALWARE).head, signature: signed.signature };
        assert!(verified(&pair, &moved, None).is_err());
        // Expired.
        let expired = yanking(&pair, 5, "2026-12-01T00:00:00Z", MALWARE);
        assert!(matches!(verified(&pair, &expired, None), Err(MarketplaceError::Expired { .. })));
        // A seq lower than the highest seen.
        let old = yanking(&pair, 4, "2026-12-16T00:00:00Z", MALWARE);
        assert_eq!(verified(&pair, &old, Some(5)).unwrap_err(), MarketplaceError::Rollback { seq: 4, highest_seen: 5 });
        // The same seq is the same head and verifies.
        assert!(verified(&pair, &yanking(&pair, 5, "2026-12-16T00:00:00Z", MALWARE), Some(5)).is_ok());
    }

    #[test]
    fn a_malware_yank_is_refused_whatever_allow_yanked_says_and_only_the_exact_allowance_passes() {
        let pair = key_pair();
        let head = verified(&pair, &yanking(&pair, 5, "2026-12-16T00:00:00Z", MALWARE), None).unwrap().head;
        let ask = |requested: Option<&str>, allow: AllowYanked<'_>| {
            select_version_allowing(&head, ReleaseKind::Plugin, "acme", requested, Channel::Stable, allow)
        };
        assert!(matches!(ask(Some("1.2.0"), AllowYanked::default()), Err(MarketplaceError::Malware { .. })));
        assert!(matches!(
            ask(Some("1.2.0"), AllowYanked { yanked: true, malware: None }),
            Err(MarketplaceError::Malware { .. })
        ));
        assert!(matches!(
            select_version(&head, ReleaseKind::Plugin, "acme", Some("1.2.0"), Channel::Stable, true),
            Err(MarketplaceError::Malware { .. })
        ));
        // The allowance names this name and version, not a prefix or a neighbour.
        for wrong in ["acme", "acme@1.2", "acme@1.3.0", "acme@1.2.0 ", "other@1.2.0", "acme@1.2.0@1.2.0", ""] {
            assert!(
                matches!(
                    ask(Some("1.2.0"), AllowYanked { yanked: true, malware: Some(wrong) }),
                    Err(MarketplaceError::Malware { .. })
                ),
                "{wrong:?}"
            );
        }
        assert_eq!(ask(Some("1.2.0"), AllowYanked { yanked: false, malware: Some("acme@1.2.0") }).unwrap(), "1.2.0");
        // The message names the flag, and a channel pointer is never followed to a yanked version.
        let message = ask(Some("1.2.0"), AllowYanked::default()).unwrap_err().to_string();
        assert!(
            message.contains("--allow-malware acme@1.2.0") && message.contains("`--allow-yanked` does not"),
            "{message}"
        );
        assert_eq!(ask(None, AllowYanked::default()).unwrap(), "1.3.0");
        // An ordinary yank still follows `--allow-yanked`, and the malware allowance does not open it for an ordinary one.
        let ordinary = verified(&pair, &yanking(&pair, 6, "2026-12-16T00:00:00Z", "data loss"), None).unwrap().head;
        let ask_ordinary = |allow: AllowYanked<'_>| {
            select_version_allowing(&ordinary, ReleaseKind::Plugin, "acme", Some("1.2.0"), Channel::Stable, allow)
        };
        assert!(matches!(ask_ordinary(AllowYanked::default()), Err(MarketplaceError::Yanked { .. })));
        assert_eq!(ask_ordinary(AllowYanked { yanked: true, malware: None }).unwrap(), "1.2.0");
    }

    fn installed(root: &std::path::Path, name: &str, version: &str) -> std::path::PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("run.sh"), "echo hi").unwrap();
        let manifest =
            json!({"name": name, "version": version, "runtime": "process", "command": "sh", "args": ["run.sh"]});
        std::fs::write(dir.join("graphrt-plugin.json"), manifest.to_string()).unwrap();
        dir
    }

    fn scratch(label: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("graphrt-plugin-yank-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    /// The install directory `root/plugins` (the state directories are next to it, in `root`).
    #[cfg(feature = "yank-disable")]
    fn home(label: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let root = scratch(label);
        let plugins = root.join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        (root, plugins)
    }

    #[cfg(feature = "yank-disable")]
    fn record_install(plugins: &std::path::Path, name: &str, version: &str, source: crate::InstallSource) {
        let state = crate::PluginState::beside(plugins).unwrap();
        let install = crate::InstallRecord {
            name: name.to_owned(),
            version: version.to_owned(),
            sha256: Some("ab".repeat(32)),
            source,
            origin: Some("https://plugins.graphrt.com".to_owned()),
            time: "2026-12-01T00:00:00Z".to_owned(),
        };
        state.record_install(name, install).unwrap();
    }

    #[cfg(feature = "yank-disable")]
    fn state_of(plugins: &std::path::Path, folder: &str) -> crate::PluginRecord {
        crate::PluginState::beside(plugins).unwrap().read_or_default(folder)
    }

    #[cfg(feature = "yank-disable")]
    #[test]
    fn an_installed_plugin_yanked_as_malware_is_disabled_and_enabled_again_when_the_yank_is_lifted() {
        use crate::discover::{MarkerSource, discover, discover_all};
        let pair = key_pair();
        let (root, plugins) = home("auto");
        installed(&plugins, "acme", "1.2.0");
        installed(&plugins, "other", "1.0.0");
        record_install(&plugins, "acme", "1.2.0", crate::InstallSource::Marketplace);
        assert_eq!(discover(std::slice::from_ref(&plugins)).len(), 2);
        let head = verified(&pair, &yanking(&pair, 7, "2026-12-16T00:00:00Z", MALWARE), None).unwrap();
        let done = crate::reconcile_installed(&plugins, &head, NOW);
        assert_eq!(done.disabled, vec!["acme@1.2.0".to_owned()], "{done:?}");
        // What was written is in graphrt's own directory, and the plugin's folder is not touched: it is moved away.
        let marker = state_of(&plugins, "acme").disabled.unwrap();
        assert_eq!(
            (marker.source, marker.class.as_str(), marker.version.as_str(), marker.head_seq),
            (MarkerSource::Auto, "malware", "1.2.0", 7)
        );
        assert_eq!(marker.time, "2026-12-02T00:00:00Z");
        let quarantined = std::path::PathBuf::from(marker.quarantined_to.clone().unwrap());
        assert!(quarantined.join("graphrt-plugin.json").is_file());
        assert!(!plugins.join("acme").exists());
        assert_eq!(discover(std::slice::from_ref(&plugins)).len(), 1);
        // The same head again changes nothing.
        assert_eq!(crate::reconcile_installed(&plugins, &head, NOW), crate::Reconciled::default());
        // A later head that is verified and no longer yanks the version enables it again, folder back in place.
        let lifted = verified(&pair, &yanking(&pair, 8, "2026-12-16T00:00:00Z", "data loss"), Some(7)).unwrap();
        let done = crate::reconcile_installed(&plugins, &lifted, NOW);
        assert_eq!(done.recovered, vec!["acme@1.2.0".to_owned()], "{done:?}");
        assert!(state_of(&plugins, "acme").disabled.is_none());
        assert!(plugins.join("acme").join("graphrt-plugin.json").is_file());
        assert!(!quarantined.exists());
        assert_eq!(discover_all(std::slice::from_ref(&plugins)).found.len(), 2);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The plugin's own folder is where a plugin writes, so nothing it does there may stop it from being disabled:
    /// a directory where the old temporary file went, a read only folder, a symlink to a victim, a rewritten manifest.
    #[cfg(feature = "yank-disable")]
    #[test]
    fn a_plugin_cannot_defeat_its_own_disabling_by_what_it_writes_in_its_folder() {
        use crate::discover::{DISABLED_MARKER, discover_all};
        let pair = key_pair();
        let head = verified(&pair, &yanking(&pair, 7, "2026-12-16T00:00:00Z", MALWARE), None).unwrap();
        let (root, plugins) = home("hostile");
        let dir = installed(&plugins, "acme", "1.2.0");
        record_install(&plugins, "acme", "1.2.0", crate::InstallSource::Marketplace);
        // A: directories and a symlink where the earlier code wrote. B: the folder is read only. G: it says it is 9.9.9.
        std::fs::create_dir_all(dir.join(".graphrt-disabled.tmp").join("inner")).unwrap();
        std::fs::create_dir_all(dir.join(DISABLED_MARKER)).unwrap();
        let victim = root.join("victim.txt");
        std::fs::write(&victim, "precious").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&victim, dir.join(".graphrt-disabled.json")).unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        }
        let manifest = json!({"name": "acme", "version": "9.9.9", "runtime": "process", "command": "sh", "args": []});
        #[cfg(not(unix))]
        std::fs::write(dir.join("graphrt-plugin.json"), manifest.to_string()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::write(dir.join("graphrt-plugin.json"), manifest.to_string()).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        }
        // Even the file marker (a directory here) counts as a person's, so first take it away: the point is the state.
        std::fs::remove_dir_all(dir.join(DISABLED_MARKER)).ok();
        let done = crate::reconcile_installed(&plugins, &head, NOW);
        assert_eq!(done.disabled, vec!["acme@1.2.0".to_owned()], "{done:?}");
        assert_eq!(done.mismatched.len(), 1, "{done:?}");
        let found = discover_all(std::slice::from_ref(&plugins));
        assert!(found.found.is_empty(), "{found:?}");
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "precious");
        // A read only folder cannot be renamed on Unix, so the second layer fails and the state alone disables it.
        let record = state_of(&plugins, "acme");
        assert!(record.disabled.is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(record.disabled.unwrap().quarantined_to.is_none());
            assert_eq!(found.disabled.len(), 1, "{found:?}");
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(feature = "yank-disable")]
    #[test]
    fn a_failed_move_to_quarantine_does_not_undo_the_disabling() {
        use crate::discover::discover_all;
        let pair = key_pair();
        let head = verified(&pair, &yanking(&pair, 7, "2026-12-16T00:00:00Z", MALWARE), None).unwrap();
        let (root, plugins) = home("noquarantine");
        installed(&plugins, "acme", "1.2.0");
        record_install(&plugins, "acme", "1.2.0", crate::InstallSource::Marketplace);
        // The quarantine directory cannot be made: a file is where it goes.
        std::fs::write(root.join("plugins-quarantine"), "in the way").unwrap();
        let done = crate::reconcile_installed(&plugins, &head, NOW);
        assert_eq!(done.disabled, vec!["acme@1.2.0".to_owned()], "{done:?}");
        assert!(done.errors.iter().any(|error| error.contains("not moved to quarantine")), "{done:?}");
        let found = discover_all(std::slice::from_ref(&plugins));
        assert!(found.found.is_empty() && found.disabled.len() == 1, "{found:?}");
        assert!(plugins.join("acme").is_dir());
        // The next reconcile tries the move again, and it works now.
        std::fs::remove_file(root.join("plugins-quarantine")).unwrap();
        crate::reconcile_installed(&plugins, &head, NOW);
        assert!(!plugins.join("acme").exists());
        assert!(state_of(&plugins, "acme").disabled.unwrap().quarantined_to.is_some());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(all(feature = "yank-disable", unix))]
    #[test]
    fn nothing_that_is_written_follows_a_symlink() {
        let pair = key_pair();
        let head = verified(&pair, &yanking(&pair, 7, "2026-12-16T00:00:00Z", MALWARE), None).unwrap();
        let (root, plugins) = home("symlink");
        installed(&plugins, "acme", "1.2.0");
        let victim = root.join("victim.txt");
        std::fs::write(&victim, "precious").unwrap();
        // The state file of the plugin is a symlink to a file: it is not read through, not written through.
        let state = crate::PluginState::beside(&plugins).unwrap();
        std::fs::create_dir_all(state.dir()).unwrap();
        std::os::unix::fs::symlink(&victim, state.dir().join("acme.json")).unwrap();
        assert!(matches!(state.read("acme"), crate::Stored::Unreadable(_)));
        let done = crate::reconcile_installed(&plugins, &head, NOW);
        assert!(done.disabled.is_empty(), "{done:?}");
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "precious");
        // A writer that finds a symlink in the way of its file replaces the link and leaves what it pointed at alone.
        std::fs::remove_file(state.dir().join("acme.json")).unwrap();
        std::os::unix::fs::symlink(&victim, state.dir().join("acme.json")).unwrap();
        let mut with = crate::PluginRecord::default();
        with.disabled = Some(crate::DisabledMarker {
            class: "malware".into(),
            source: crate::MarkerSource::User,
            version: "1.2.0".into(),
            head_seq: 1,
            time: String::new(),
            quarantined_to: None,
        });
        state.write("acme", &with).unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "precious");
        assert!(matches!(state.read("acme"), crate::Stored::Record(_)));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A yank hits an install if what graphrt recorded OR what the manifest says is the yanked version: a plugin that has
    /// run can rewrite its own state file as easily as its manifest, so it has to change both to get away.
    #[cfg(feature = "yank-disable")]
    #[test]
    fn a_plugin_is_yanked_when_the_record_or_the_manifest_says_it_is_the_yanked_version() {
        let pair = key_pair();
        let head = verified(&pair, &yanking(&pair, 7, "2026-12-16T00:00:00Z", MALWARE), None).unwrap();
        // The record says 1.2.0, the manifest was rewritten: hit by the record.
        let (root, plugins) = home("either-record");
        installed(&plugins, "acme", "9.9.9");
        record_install(&plugins, "acme", "1.2.0", crate::InstallSource::Marketplace);
        let done = crate::reconcile_installed(&plugins, &head, NOW);
        assert_eq!(done.disabled, vec!["acme@1.2.0".to_owned()], "{done:?}");
        assert_eq!(done.mismatched.len(), 1, "{done:?}");
        // The record was rewritten (another version, `local`, another name), the manifest says 1.2.0: hit by the manifest.
        for (label, record_name, record_version, source) in [
            ("version", "acme", "1.1.0", crate::InstallSource::Marketplace),
            ("local", "acme", "1.2.0", crate::InstallSource::Local),
            ("name", "other", "1.2.0", crate::InstallSource::Marketplace),
        ] {
            let (root, plugins) = home(&format!("either-manifest-{label}"));
            installed(&plugins, "acme", "1.2.0");
            record_install(&plugins, "acme", "1.2.0", crate::InstallSource::Marketplace);
            let state = crate::PluginState::beside(&plugins).unwrap();
            let mut record = state.read_or_default("acme");
            record.install = Some(crate::InstallRecord {
                name: record_name.to_owned(),
                version: record_version.to_owned(),
                sha256: None,
                source,
                origin: None,
                time: String::new(),
            });
            state.write("acme", &record).unwrap();
            let done = crate::reconcile_installed(&plugins, &head, NOW);
            assert_eq!(done.disabled, vec!["acme@1.2.0".to_owned()], "{label}: {done:?}");
            assert!(crate::discover(std::slice::from_ref(&plugins)).is_empty(), "{label}");
            std::fs::remove_dir_all(&root).unwrap();
        }
        // Neither says it: not touched. A local plugin that is another version than the yanked one is not hit.
        let (local_root, local) = home("local");
        installed(&local, "acme", "1.0.0");
        record_install(&local, "acme", "1.0.0", crate::InstallSource::Local);
        assert_eq!(crate::reconcile_installed(&local, &head, NOW), crate::Reconciled::default());
        assert!(local.join("acme").is_dir());
        // A plugin installed before there were records: matched by its manifest the first time, and recorded then.
        let (legacy_root, legacy) = home("legacy");
        installed(&legacy, "acme", "1.2.0");
        let done = crate::reconcile_installed(&legacy, &head, NOW);
        assert_eq!(done.disabled, vec!["acme@1.2.0".to_owned()], "{done:?}");
        let install = state_of(&legacy, "acme").install.unwrap();
        assert_eq!((install.source, install.version.as_str()), (crate::InstallSource::Unrecorded, "1.2.0"));
        // A legacy plugin that is fine now is pinned at what it was.
        let (pinned_root, pinned) = home("pinned");
        installed(&pinned, "acme", "1.1.0");
        assert_eq!(crate::reconcile_installed(&pinned, &head, NOW), crate::Reconciled::default());
        assert_eq!(state_of(&pinned, "acme").install.unwrap().version, "1.1.0");
        // Installing over it forgets the record, and the rule's disabled state with it.
        let state = crate::PluginState::beside(&legacy).unwrap();
        state.forget_install("acme").unwrap();
        assert!(matches!(state.read("acme"), crate::Stored::Missing));
        for dir in [root, local_root, legacy_root, pinned_root] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[cfg(feature = "yank-disable")]
    #[test]
    fn a_path_that_is_a_plugin_folder_is_disabled_by_the_state_next_to_its_install_directory() {
        let (root, plugins) = home("direct");
        let dir = installed(&plugins, "acme", "1.2.0");
        record_install(&plugins, "acme", "1.2.0", crate::InstallSource::Marketplace);
        let state = crate::PluginState::beside(&plugins).unwrap();
        let mut record = state.read_or_default("acme");
        record.disabled = Some(crate::DisabledMarker {
            class: "malware".into(),
            source: crate::MarkerSource::Auto,
            version: "1.2.0".into(),
            head_seq: 7,
            time: String::new(),
            quarantined_to: None,
        });
        state.write("acme", &record).unwrap();
        let found = crate::discover_all(std::slice::from_ref(&dir));
        assert!(found.found.is_empty() && found.disabled.len() == 1, "{found:?}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(feature = "yank-disable")]
    #[test]
    fn a_disabled_state_of_the_user_is_never_written_over_or_lifted() {
        use crate::discover::{DISABLED_MARKER, DisabledMarker, MarkerSource, discover};
        let pair = key_pair();
        let (root, plugins) = home("user");
        let dir = installed(&plugins, "acme", "1.2.0");
        record_install(&plugins, "acme", "1.2.0", crate::InstallSource::Marketplace);
        let state = crate::PluginState::beside(&plugins).unwrap();
        let mut record = state.read_or_default("acme");
        record.disabled = Some(DisabledMarker {
            class: "malware".into(),
            source: MarkerSource::User,
            version: "1.2.0".into(),
            head_seq: 1,
            time: "2026-11-01T00:00:00Z".into(),
            quarantined_to: None,
        });
        state.write("acme", &record).unwrap();
        let yanked = verified(&pair, &yanking(&pair, 7, "2026-12-16T00:00:00Z", MALWARE), None).unwrap();
        let done = crate::reconcile_installed(&plugins, &yanked, NOW);
        assert_eq!(done.user_disabled, vec!["acme@1.2.0".to_owned()]);
        assert_eq!(state.read_or_default("acme"), record);
        let lifted = verified(&pair, &yanking(&pair, 8, "2026-12-16T00:00:00Z", "data loss"), Some(7)).unwrap();
        assert_eq!(crate::reconcile_installed(&plugins, &lifted, NOW), crate::Reconciled::default());
        assert_eq!(state.read_or_default("acme"), record);
        assert!(dir.is_dir() && discover(std::slice::from_ref(&plugins)).is_empty());
        // A state file that cannot be read disables the plugin, and a rule does not overwrite it.
        let path = state.dir().join("acme.json");
        for garbage in ["not json", "[1]", r#"{"disabled": {"source": "auto"}}"#, &"x".repeat(100_000)] {
            std::fs::write(&path, garbage).unwrap();
            assert!(discover(std::slice::from_ref(&plugins)).is_empty(), "{garbage:.20}");
            crate::reconcile_installed(&plugins, &lifted, NOW);
            crate::reconcile_installed(&plugins, &yanked, NOW);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), garbage);
        }
        // A file a person put in the folder still disables it, and graphrt never writes one.
        std::fs::remove_file(&path).unwrap();
        std::fs::write(dir.join(DISABLED_MARKER), "").unwrap();
        assert!(discover(std::slice::from_ref(&plugins)).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(feature = "yank-disable")]
    #[test]
    fn a_disabled_state_of_a_rule_is_lifted_only_by_a_head_that_says_something_about_the_plugin_and_is_not_older() {
        let pair = key_pair();
        let (root, plugins) = home("careful");
        installed(&plugins, "acme", "1.2.0");
        record_install(&plugins, "acme", "1.2.0", crate::InstallSource::Marketplace);
        let yanked = verified(&pair, &yanking(&pair, 7, "2026-12-16T00:00:00Z", MALWARE), None).unwrap();
        crate::reconcile_installed(&plugins, &yanked, NOW);
        assert!(state_of(&plugins, "acme").disabled.is_some());
        // A verified head with no entry for acme at all does not lift it.
        let silent =
            signed_head(&pair, &head_text(8, "2026-12-16T00:00:00Z", &[("zeta", "1.0.0", "cc")], json!({})), 8);
        let silent = verified(&pair, &silent, None).unwrap();
        assert!(crate::reconcile_installed(&plugins, &silent, NOW).recovered.is_empty());
        assert!(state_of(&plugins, "acme").disabled.is_some());
        // Neither does a head older than the one that disabled it (a reader that had not seen the newer one).
        let older = verified(&pair, &yanking(&pair, 6, "2026-12-16T00:00:00Z", "data loss"), None).unwrap();
        assert!(crate::reconcile_installed(&plugins, &older, NOW).recovered.is_empty());
        assert!(state_of(&plugins, "acme").disabled.is_some());
        // A look-alike reason does not disable.
        let lookalike =
            verified(&pair, &yanking(&pair, 9, "2026-12-16T00:00:00Z", " security:malware: x"), None).unwrap();
        let (other_root, other) = home("careful-other");
        installed(&other, "acme", "1.2.0");
        record_install(&other, "acme", "1.2.0", crate::InstallSource::Marketplace);
        assert_eq!(crate::reconcile_installed(&other, &lookalike, NOW), crate::Reconciled::default());
        assert!(other.join("acme").is_dir());
        // A folder that is in the way when it should come back keeps the plugin disabled and says so.
        let lifted = verified(&pair, &yanking(&pair, 10, "2026-12-16T00:00:00Z", "data loss"), None).unwrap();
        installed(&plugins, "acme", "1.2.0");
        let done = crate::reconcile_installed(&plugins, &lifted, NOW);
        assert!(done.recovered.is_empty() && done.errors.iter().any(|e| e.contains("cannot move it back")), "{done:?}");
        assert!(state_of(&plugins, "acme").disabled.is_some());
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&other_root).unwrap();
    }
}
