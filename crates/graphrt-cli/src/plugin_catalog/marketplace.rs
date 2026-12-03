//! The plugin marketplace (plugins.graphrt.com): `graphrt plugin install` and
//! `plugin search` read it first, and fall back to the static signed index.
//!
//! The marketplace serves documents signed by the graphrt-plugins release key
//! (see [`graphrt_plugin::marketplace`]); the server itself is not trusted:
//!
//! 1. `GET /v1/head`: verified with the catalog keys, its `seq` may not be
//!    lower than the highest one accepted from this marketplace and key
//!    (`~/.graphrt/plugin-marketplace-state.json`), and it may not be expired.
//! 2. The version to install is the requested one (any version the head pins,
//!    so `name@1.2.0` works for every published version) or the head's
//!    `stable` pointer; a yanked version is refused.
//! 3. `GET /v1/plugins/<name>/<version>`: the statement must verify and be the
//!    exact bytes the head pins. Its `entry` is the version's catalog entry
//!    (tarball URL, sha256, platforms), checked and installed as before.
//!
//! | The marketplace | Then |
//! | --- | --- |
//! | cannot be reached, answers an error, or its head expired | the static index is used (a note on stderr) |
//! | answers with a document that does not verify, or an older `seq` | an error, no fallback |
//!
//! `--index` or `$GRAPHRT_PLUGIN_INDEX` means the static index only.
//! `--marketplace` or `$GRAPHRT_MARKETPLACE` names another marketplace
//! (`off` turns it off); an explicitly named marketplace never falls back.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use graphrt_plugin::catalog_signature::CatalogKeys;
use graphrt_plugin::marketplace::{
    Channel, DEFAULT_MARKETPLACE_URL, MAX_HEAD_BYTES, MAX_STATEMENT_BYTES, MarketplaceError, ReleaseKind, SignedHead,
    SignedStatement, VerifiedHead, now_unix_seconds, select_version, verify_head, verify_statement,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::fetch::{FetchLimits, Location, fetch_bytes, read_capped};
use super::index::printable;
use crate::error::CliError;

/// Environment variable naming the marketplace (`--marketplace` wins; `off` turns it off).
pub const MARKETPLACE_ENV: &str = "GRAPHRT_MARKETPLACE";
const STATE_FILE: &str = "plugin-marketplace-state.json";
const MAX_STATE_BYTES: u64 = 1024 * 1024;
const HEAD_LIMITS: FetchLimits =
    FetchLimits { max_bytes: MAX_HEAD_BYTES as u64 + 8 * 1024, timeout: Duration::from_secs(20) };
const STATEMENT_LIMITS: FetchLimits =
    FetchLimits { max_bytes: MAX_STATEMENT_BYTES as u64 + 8 * 1024, timeout: Duration::from_secs(30) };
/// A page of 200 statements (each well under the statement limit in practice).
const PAGE_LIMITS: FetchLimits = FetchLimits { max_bytes: 64 * 1024 * 1024, timeout: Duration::from_secs(60) };
const PAGE_SIZE: usize = 200;
const MAX_PAGES: usize = 100;

/// Where plugin names are looked up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogChoice {
    /// The marketplace at this base URL; `explicit` when the user named it
    /// (then it never falls back to the static index).
    Marketplace { base_url: String, explicit: bool },
    /// The static signed index only.
    StaticIndex,
}

/// `--marketplace`, then `--index` / `$GRAPHRT_PLUGIN_INDEX` (static), then
/// `$GRAPHRT_MARKETPLACE` (`off` = static), then plugins.graphrt.com.
pub fn choose(marketplace_flag: Option<&str>, index_flag: Option<&str>) -> CatalogChoice {
    let environment = |name: &str| std::env::var(name).ok().filter(|value| !value.trim().is_empty());
    choose_from(marketplace_flag, index_flag, environment(super::INDEX_ENV), environment(MARKETPLACE_ENV))
}

fn choose_from(
    marketplace_flag: Option<&str>,
    index_flag: Option<&str>,
    index_env: Option<String>,
    marketplace_env: Option<String>,
) -> CatalogChoice {
    if let Some(flag) = marketplace_flag {
        return CatalogChoice::Marketplace { base_url: normalize(flag), explicit: true };
    }
    if index_flag.is_some() || index_env.is_some() {
        return CatalogChoice::StaticIndex;
    }
    match marketplace_env {
        Some(value) if matches!(value.trim(), "off" | "none" | "0" | "false") => CatalogChoice::StaticIndex,
        Some(value) => CatalogChoice::Marketplace { base_url: normalize(&value), explicit: true },
        None => CatalogChoice::Marketplace { base_url: DEFAULT_MARKETPLACE_URL.to_owned(), explicit: false },
    }
}

fn normalize(base_url: &str) -> String {
    base_url.trim().trim_end_matches('/').to_owned()
}

/// Why the marketplace was not used.
#[derive(Debug)]
pub enum OpenError {
    /// Unreachable, an error answer, an unreadable answer or an expired head:
    /// the static index may be used instead.
    Unavailable(String),
    /// A document that does not verify or a rollback: never a reason to use another source.
    Refused(CliError),
}

/// A marketplace whose head verified.
pub struct Marketplace {
    base_url: String,
    keys: CatalogKeys,
    head: VerifiedHead,
}

impl std::fmt::Debug for Marketplace {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Marketplace")
            .field("base_url", &self.base_url)
            .field("seq", &self.head.head.seq)
            .finish()
    }
}

#[derive(Debug, Deserialize)]
struct StatementItem {
    statement: String,
    signature: String,
}

#[derive(Debug, Deserialize)]
struct ListPage {
    #[serde(default)]
    items: Vec<StatementItem>,
    #[serde(default)]
    next_cursor: Option<String>,
}

impl Marketplace {
    /// Fetches and verifies the head, and records its `seq`.
    ///
    /// # Errors
    /// [`OpenError`]: whether the static index may be used instead.
    pub fn open(base_url: &str, keys: CatalogKeys) -> Result<Self, OpenError> {
        let location = https_location(base_url).map_err(|error| OpenError::Refused(CliError::usage(error)))?;
        let bytes = fetch_bytes(&Location::Https(format!("{base_url}/v1/head")), HEAD_LIMITS)
            .map_err(OpenError::Unavailable)?;
        let signed: SignedHead = serde_json::from_slice(&bytes)
            .map_err(|error| OpenError::Unavailable(format!("{location}/v1/head is not a signed head: {error}")))?;
        let state_path = default_state_path();
        let mut state = state_path.as_deref().map(read_state).unwrap_or_default();
        let verified_key = keys
            .verify(signed.head.as_bytes(), &signed.signature)
            .map(|verified| verified.public_key)
            .map_err(|error| OpenError::Refused(refused(base_url, &MarketplaceError::from(error))))?;
        let highest_seen = state.highest_seq(base_url, &verified_key);
        let head = match verify_head(&keys, &signed, now_unix_seconds(), highest_seen) {
            Ok(head) => head,
            Err(error @ MarketplaceError::Expired { .. }) => return Err(OpenError::Unavailable(error.to_string())),
            Err(error) => return Err(OpenError::Refused(refused(base_url, &error))),
        };
        if let Some(state_path) = state_path {
            state.record(base_url, &head.public_key, head.head.seq);
            write_state(&state_path, &state);
        }
        Ok(Self { base_url: base_url.to_owned(), keys, head })
    }

    /// The base URL as an index location (tarball URLs must be https://).
    pub fn location(&self) -> Location {
        Location::Https(self.base_url.clone())
    }

    /// The catalog entry of `name` at `requested` (else the `channel` pointer),
    /// from a statement that verified against the head, with a note when the
    /// plugin is deprecated or the version yanked (`allow_yanked`).
    ///
    /// # Errors
    /// Usage errors for an unknown name or version and a yanked version
    /// without `allow_yanked`; failures for a statement that cannot be fetched
    /// or does not verify.
    pub fn entry<T: DeserializeOwned>(&self, kind: ReleaseKind, request: &Request<'_>) -> Result<Listed<T>, CliError> {
        let name = request.name;
        let version =
            select_version(&self.head.head, kind, name, request.version, request.channel, request.allow_yanked)
                .map_err(|error| CliError::usage(format!("{}: {}", self.base_url, printable(&error.to_string()))))?;
        let section = section_of(kind);
        let url = format!("{}/v1/{section}/{name}/{version}", self.base_url);
        let bytes = fetch_bytes(&Location::Https(url.clone()), STATEMENT_LIMITS).map_err(CliError::failed)?;
        let item: StatementItem =
            serde_json::from_slice(&bytes).map_err(|error| CliError::failed(format!("{url}: {error}")))?;
        let listed = self.verified::<T>(kind, item).map_err(|error| CliError::failed(format!("{url}: {error}")))?;
        if listed.name != name || listed.version != version {
            return Err(CliError::failed(format!(
                "{url}: the signed statement is for {} {}",
                printable(&listed.name),
                printable(&listed.version)
            )));
        }
        Ok(listed)
    }

    /// The current entry of `channel` of every plugin or skill whose name or
    /// description matches `query`, sorted by name. Entries that do not verify
    /// are left out (with a warning), and so are yanked ones; the server's
    /// order and filtering are not trusted for anything but which ones to show.
    ///
    /// # Errors
    /// Failures when a page cannot be fetched.
    pub fn search<T: DeserializeOwned>(
        &self,
        kind: ReleaseKind,
        query: Option<&str>,
        channel: Channel,
    ) -> Result<Vec<Listed<T>>, CliError> {
        let mut entries = BTreeMap::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut url =
                format!("{}/v1/{}?limit={PAGE_SIZE}&channel={}", self.base_url, section_of(kind), channel.as_str());
            if let Some(query) = query.filter(|query| !query.trim().is_empty()) {
                url.push_str(&format!("&q={}", percent_encode(query.trim())));
            }
            if let Some(cursor) = &cursor {
                url.push_str(&format!("&cursor={}", percent_encode(cursor)));
            }
            let bytes = fetch_bytes(&Location::Https(url.clone()), PAGE_LIMITS).map_err(CliError::failed)?;
            let page: ListPage =
                serde_json::from_slice(&bytes).map_err(|error| CliError::failed(format!("{url}: {error}")))?;
            for item in page.items {
                match self.verified::<T>(kind, item) {
                    Ok(listed) => {
                        let current = self
                            .head
                            .head
                            .entry(kind, &listed.name)
                            .and_then(|head_entry| head_entry.pointer(channel))
                            .is_some_and(|pointer| pointer == listed.version);
                        if current && listed.yanked.is_none() {
                            entries.insert(listed.name.clone(), listed);
                        }
                    }
                    Err(error) => eprintln!("warning: {}: skipping an entry: {}", self.base_url, printable(&error)),
                }
            }
            match page.next_cursor {
                Some(next) if !next.is_empty() => cursor = Some(next),
                _ => return Ok(entries.into_values().collect()),
            }
        }
        Ok(entries.into_values().collect())
    }

    fn verified<T: DeserializeOwned>(&self, kind: ReleaseKind, item: StatementItem) -> Result<Listed<T>, String> {
        let signed = SignedStatement { statement: item.statement, signature: item.signature };
        let verified = verify_statement(&self.keys, &self.head.head, &signed).map_err(|error| error.to_string())?;
        let statement = verified.statement;
        if statement.kind != kind {
            return Err(format!("{} is not a {}", statement.name, kind.as_str()));
        }
        let deprecated =
            self.head.head.entry(kind, &statement.name).and_then(|entry| deprecation_text(entry.deprecated.as_ref()));
        let entry = serde_json::from_value::<T>(statement.entry)
            .map_err(|error| format!("{}@{}: {error}", statement.name, statement.version))?;
        Ok(Listed { entry, name: statement.name, version: statement.version, yanked: verified.yanked, deprecated })
    }
}

/// What `install` asks the marketplace for.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    pub name: &'a str,
    /// `name@version`, if given.
    pub version: Option<&'a str>,
    /// `--channel` (stable unless given).
    pub channel: Channel,
    /// `--allow-yanked`: a pinned yanked version is installed with a warning.
    pub allow_yanked: bool,
}

/// A verified entry and what the head says about it.
#[derive(Clone, Debug)]
pub struct Listed<T> {
    pub entry: T,
    pub name: String,
    pub version: String,
    /// Why this version was yanked.
    pub yanked: Option<String>,
    /// Why the plugin or skill is deprecated.
    pub deprecated: Option<String>,
}

impl<T> Listed<T> {
    /// Prints the yank and deprecation warnings to stderr.
    pub fn warn(&self, kind: ReleaseKind) {
        if let Some(reason) = &self.yanked {
            eprintln!(
                "warning: {} {}@{} was yanked: {}",
                kind.as_str(),
                printable(&self.name),
                printable(&self.version),
                printable(reason)
            );
        }
        if let Some(reason) = &self.deprecated {
            eprintln!("warning: {} {} is deprecated: {}", kind.as_str(), printable(&self.name), printable(reason));
        }
    }
}

fn section_of(kind: ReleaseKind) -> &'static str {
    match kind {
        ReleaseKind::Plugin => "plugins",
        ReleaseKind::Skill => "skills",
    }
}

/// `deprecated` is a reason string (or, from a newer publisher, an object with one).
fn deprecation_text(deprecated: Option<&serde_json::Value>) -> Option<String> {
    match deprecated? {
        serde_json::Value::Null => None,
        serde_json::Value::String(reason) => Some(reason.clone()),
        other => Some(other.get("reason").and_then(serde_json::Value::as_str).unwrap_or("deprecated").to_owned()),
    }
}

/// `--channel`: `stable` or `beta`.
///
/// # Errors
/// A usage error for anything else.
pub fn parse_channel(text: Option<&str>) -> Result<Channel, CliError> {
    match text {
        None => Ok(Channel::Stable),
        Some(text) => Channel::parse(text)
            .ok_or_else(|| CliError::usage(format!("unknown channel `{}` (stable, beta)", printable(text)))),
    }
}

fn refused(base_url: &str, error: &MarketplaceError) -> CliError {
    CliError::failed(printable(&format!(
        "{base_url}: {error}; refusing it and not falling back to another catalog (use `--index` for the static \
         catalog if you trust it)"
    )))
}

fn https_location(base_url: &str) -> Result<String, String> {
    if base_url.starts_with("https://") && !base_url["https://".len()..].is_empty() {
        Ok(base_url.to_owned())
    } else {
        Err(format!("the marketplace must be an https:// URL, not `{}`", printable(base_url)))
    }
}

/// Percent-encodes everything but unreserved characters.
fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (byte as char).to_string(),
            other => format!("%{other:02X}"),
        })
        .collect()
}

/// Highest accepted head `seq` per marketplace URL, then per base64 public key.
#[derive(Debug, Default, Deserialize, Serialize)]
struct State {
    #[serde(default)]
    marketplaces: BTreeMap<String, BTreeMap<String, u64>>,
}

impl State {
    fn highest_seq(&self, base_url: &str, public_key: &str) -> Option<u64> {
        self.marketplaces.get(base_url).and_then(|keys| keys.get(public_key)).copied()
    }

    fn record(&mut self, base_url: &str, public_key: &str, seq: u64) {
        let seen = self.marketplaces.entry(base_url.to_owned()).or_default().entry(public_key.to_owned()).or_insert(0);
        *seen = (*seen).max(seq);
    }
}

/// `~/.graphrt/plugin-marketplace-state.json`, if a home directory is known.
fn default_state_path() -> Option<PathBuf> {
    Some(graphrt_plugin::default_install_dir()?.parent()?.join(STATE_FILE))
}

fn read_state(path: &Path) -> State {
    let Ok(file) = std::fs::File::open(path) else { return State::default() };
    match read_capped(file, MAX_STATE_BYTES).map(|bytes| serde_json::from_slice::<State>(&bytes)) {
        Ok(Ok(state)) => state,
        Ok(Err(error)) => {
            eprintln!("warning: ignoring the unreadable {}: {error}", path.display());
            State::default()
        }
        Err(error) => {
            eprintln!("warning: ignoring the unreadable {}: {error}", path.display());
            State::default()
        }
    }
}

fn write_state(path: &Path, state: &State) {
    let result = serde_json::to_vec_pretty(state).map_err(|error| error.to_string()).and_then(|bytes| {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let staged = path.with_extension("json.tmp");
        std::fs::write(&staged, bytes).map_err(|error| error.to_string())?;
        std::fs::rename(&staged, path).map_err(|error| error.to_string())
    });
    if let Err(error) = result {
        eprintln!("warning: cannot write {}: {error}", path.display());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn the_marketplace_is_the_default_and_an_index_means_static() {
        let default = CatalogChoice::Marketplace { base_url: DEFAULT_MARKETPLACE_URL.to_owned(), explicit: false };
        assert_eq!(choose_from(None, None, None, None), default);
        assert_eq!(choose_from(None, Some("index.json"), None, None), CatalogChoice::StaticIndex);
        assert_eq!(choose_from(None, None, Some("https://x/index.json".into()), None), CatalogChoice::StaticIndex);
        assert_eq!(choose_from(None, None, None, Some("off".into())), CatalogChoice::StaticIndex);
        assert_eq!(
            choose_from(None, None, None, Some("https://m.example/".into())),
            CatalogChoice::Marketplace { base_url: "https://m.example".into(), explicit: true }
        );
        assert_eq!(
            choose_from(Some("https://m.example"), Some("index.json"), None, None),
            CatalogChoice::Marketplace { base_url: "https://m.example".into(), explicit: true }
        );
    }

    #[test]
    fn the_state_keeps_the_highest_seq_per_marketplace_and_key() {
        let mut state = State::default();
        assert_eq!(state.highest_seq("https://m", "k"), None);
        state.record("https://m", "k", 5);
        state.record("https://m", "k", 3);
        state.record("https://other", "k", 9);
        assert_eq!(state.highest_seq("https://m", "k"), Some(5));
        assert_eq!(state.highest_seq("https://m", "k2"), None);
    }

    #[test]
    fn the_state_round_trips_and_a_broken_file_counts_as_empty() {
        let dir = std::env::temp_dir().join(format!("graphrt-marketplace-state-{}", std::process::id()));
        let path = dir.join(STATE_FILE);
        let mut state = State::default();
        state.record("https://m", "k", 7);
        write_state(&path, &state);
        assert_eq!(read_state(&path).highest_seq("https://m", "k"), Some(7));
        std::fs::write(&path, b"not json").unwrap();
        assert_eq!(read_state(&path).highest_seq("https://m", "k"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_https_marketplaces_are_used() {
        assert!(https_location("https://plugins.graphrt.com").is_ok());
        for bad in ["http://plugins.graphrt.com", "https://", "file:///tmp", "plugins.graphrt.com"] {
            assert!(https_location(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn channels_parse_and_unknown_ones_are_usage_errors() {
        assert_eq!(parse_channel(None).unwrap(), Channel::Stable);
        assert_eq!(parse_channel(Some("beta")).unwrap(), Channel::Beta);
        assert_eq!(parse_channel(Some("nightly")).unwrap_err().code, crate::error::EXIT_INVALID);
    }

    #[test]
    fn deprecations_are_a_reason_or_an_object_with_one() {
        assert_eq!(deprecation_text(None), None);
        assert_eq!(deprecation_text(Some(&serde_json::Value::Null)), None);
        assert_eq!(deprecation_text(Some(&serde_json::json!("use b"))).as_deref(), Some("use b"));
        assert_eq!(deprecation_text(Some(&serde_json::json!({"reason": "gone"}))).as_deref(), Some("gone"));
        assert_eq!(deprecation_text(Some(&serde_json::json!({}))).as_deref(), Some("deprecated"));
    }

    #[test]
    fn queries_are_percent_encoded() {
        assert_eq!(percent_encode("send email&x=1"), "send%20email%26x%3D1");
    }
}
