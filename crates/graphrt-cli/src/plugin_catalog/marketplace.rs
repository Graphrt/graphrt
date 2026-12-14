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
    AllowYanked, Channel, DEFAULT_MARKETPLACE_URL, MAX_HEAD_BYTES, MAX_STATEMENT_BYTES, MarketplaceError, ReleaseKind,
    SignedHead, SignedStatement, VerifiedHead, YankClass, now_unix_seconds, select_version_allowing, verify_head,
    verify_statement,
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
        Self::open_with(base_url, keys, HEAD_LIMITS)
    }

    /// [`Self::open`] with the limits of the request for the head (the check at start asks for two seconds).
    ///
    /// # Errors
    /// As [`Self::open`].
    pub fn open_with(base_url: &str, keys: CatalogKeys, limits: FetchLimits) -> Result<Self, OpenError> {
        let location = https_location(base_url).map_err(|error| OpenError::Refused(CliError::usage(error)))?;
        let bytes =
            fetch_bytes(&Location::Https(format!("{base_url}/v1/head")), limits).map_err(OpenError::Unavailable)?;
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
        #[cfg(feature = "plugin-yank")]
        write_cache(base_url, &signed);
        Ok(Self { base_url: base_url.to_owned(), keys, head })
    }

    /// Applies the head that verified to what is installed: see [`apply_head`]. Skills of the default skill store too.
    #[cfg(feature = "plugin-yank")]
    pub fn apply_to_installed(&self, install_dir: &std::path::Path) {
        apply_head(&self.head, install_dir, &default_skill_roots());
    }

    /// The head that verified.
    #[cfg(feature = "plugin-yank")]
    pub fn head(&self) -> &VerifiedHead {
        &self.head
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
        let version = select_version_allowing(
            &self.head.head,
            kind,
            name,
            request.version,
            request.channel,
            AllowYanked { yanked: request.allow_yanked, malware: request.allow_malware },
        )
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
        // The class of the yank is read from the head that verified, not from the statement.
        let malware = self.head.yank(kind, name, &version).is_some_and(|yank| yank.class == YankClass::Malware);
        Ok(Listed { malware, ..listed })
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

    /// The names of `kind` that match `query` (a part of the name, any case; all of them without a query) and have
    /// no stable version, only a pre-release that was not yanked, with that version, sorted by name. A search of the
    /// stable channel does not list them, so the person is told where they are.
    pub fn prerelease_only(&self, kind: ReleaseKind, query: Option<&str>) -> Vec<(String, String)> {
        let needle = query.map(|query| query.trim().to_lowercase()).filter(|query| !query.is_empty());
        self.head
            .head
            .section(kind)
            .iter()
            .filter(|(name, _)| needle.as_ref().is_none_or(|needle| name.to_lowercase().contains(needle)))
            .filter_map(|(name, entry)| entry.prerelease_only().map(|version| (name.clone(), version.to_owned())))
            .collect()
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
        Ok(Listed {
            entry,
            name: statement.name,
            version: statement.version,
            yanked: verified.yanked,
            deprecated,
            malware: false,
        })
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
    /// `--allow-malware`: the one `name@version` installed although it was yanked as malware.
    pub allow_malware: Option<&'a str>,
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
    /// The yank is a malware yank (the reason starts with `security:malware: ` in a head that verified).
    pub malware: bool,
}

impl<T> Listed<T> {
    /// Prints the yank and deprecation warnings to stderr.
    pub fn warn(&self, kind: ReleaseKind) {
        for line in self.warnings(kind) {
            eprintln!("{line}");
        }
    }

    /// The yank and deprecation warnings, every text of the catalog in them cleaned.
    pub fn warnings(&self, kind: ReleaseKind) -> Vec<String> {
        let mut lines = Vec::new();
        if self.malware
            && let Some(reason) = &self.yanked
        {
            lines.push(format!(
                "WARNING: {} {}@{} was yanked as MALWARE and you asked to install it anyway (`--allow-malware`): {}",
                kind.as_str(),
                printable(&self.name),
                printable(&self.version),
                printable(reason)
            ));
            lines.push(format!(
                "WARNING: it can steal your data or damage your computer. Remove it with `graphrt plugin remove {}`.",
                printable(&self.name)
            ));
        } else if let Some(reason) = &self.yanked {
            lines.push(format!(
                "warning: {} {}@{} was yanked: {}",
                kind.as_str(),
                printable(&self.name),
                printable(&self.version),
                printable(reason)
            ));
        }
        if let Some(reason) = &self.deprecated {
            lines.push(format!(
                "warning: {} {} is deprecated: {}",
                kind.as_str(),
                printable(&self.name),
                printable(reason)
            ));
        }
        lines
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

/// The skill stores that are checked besides the ones a command names: `~/.graphrt/skills`.
#[cfg(feature = "plugin-yank")]
pub fn default_skill_roots() -> Vec<PathBuf> {
    #[cfg(feature = "skills")]
    {
        graphrt_skill::SkillStore::default_root().into_iter().collect()
    }
    #[cfg(not(feature = "skills"))]
    {
        Vec::new()
    }
}

/// Applies a head that verified to the plugins installed in `install_dir` and the catalog skills in `skill_roots`: a
/// version yanked as malware is disabled (a plugin in graphrt's own state, outside its folder, and its folder is moved to
/// quarantine; a skill is turned off with the reason), and one that a rule disabled is enabled again when the head no
/// longer yanks that version. What a person disabled is never touched. Says what it did on stderr.
#[cfg(feature = "plugin-yank")]
pub fn apply_head(head: &VerifiedHead, install_dir: &Path, skill_roots: &[PathBuf]) {
    let now = now_unix_seconds();
    print_reconciled(&graphrt_plugin::reconcile_installed(install_dir, head, now));
    #[cfg(feature = "skills")]
    for root in skill_roots {
        if root.join("index.json").is_file() {
            print_skills_reconciled(&reconcile_skills(&graphrt_skill::SkillStore::open(root), head, now));
        }
    }
    #[cfg(not(feature = "skills"))]
    let _ = skill_roots;
}

/// What [`reconcile_skills`] did, as `name@version`.
#[cfg(all(feature = "plugin-yank", feature = "skills"))]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SkillsReconciled {
    /// Skills turned off now.
    pub disabled: Vec<String>,
    /// Skills that a rule had turned off and are on again.
    pub recovered: Vec<String>,
    /// A skill that could not be changed.
    pub errors: Vec<String>,
}

/// The skills of `store` that came from the catalog, against a head that verified (the class of a yank is read only
/// from it): a version yanked as malware is turned off with the reason (`disabled_by_rule`); a skill that a rule turned
/// off is turned on again only by a head that has an entry for it, is not older than the one that turned it off, and
/// no longer yanks that version. A skill that a person turned off is left as it is.
#[cfg(all(feature = "plugin-yank", feature = "skills"))]
pub fn reconcile_skills(store: &graphrt_skill::SkillStore, head: &VerifiedHead, now_unix: i64) -> SkillsReconciled {
    let mut done = SkillsReconciled::default();
    let Ok(entries) = store.list() else { return done };
    for entry in entries {
        if entry.origin.kind != graphrt_skill::OriginKind::Catalog {
            continue;
        }
        let Some(version) = entry.origin.version.clone() else { continue };
        let label = format!("{}@{version}", entry.name);
        let malware =
            head.yank(ReleaseKind::Skill, &entry.name, &version).is_some_and(|yank| yank.class == YankClass::Malware);
        if malware {
            if entry.disabled_by_rule.as_ref().is_some_and(|why| why.version == version) {
                continue;
            }
            let why = graphrt_skill::DisabledByRule {
                class: "malware".to_owned(),
                version,
                head_seq: head.head.seq,
                time: graphrt_plugin::format_utc_seconds(now_unix),
            };
            match store.disable_by_rule(&entry.name, why) {
                Ok(changed) if changed.disabled_by_rule.is_some() => done.disabled.push(label),
                Ok(_) => {}
                Err(error) => done.errors.push(format!("skill {label}: cannot turn it off: {error}")),
            }
            continue;
        }
        let Some(why) = &entry.disabled_by_rule else { continue };
        if head.head.entry(ReleaseKind::Skill, &entry.name).is_some() && head.head.seq >= why.head_seq {
            match store.enable_after_rule(&entry.name) {
                Ok(_) => done.recovered.push(label),
                Err(error) => done.errors.push(format!("skill {label}: cannot turn it on: {error}")),
            }
        }
    }
    done
}

#[cfg(all(feature = "plugin-yank", feature = "skills"))]
fn print_skills_reconciled(done: &SkillsReconciled) {
    for label in &done.disabled {
        eprintln!(
            "WARNING: skill {} was yanked as MALWARE by the marketplace and is turned off now. Agents that list it fail \
             with that reason; remove it with `graphrt skill remove`; it is turned on again if the marketplace lifts the yank.",
            printable(label)
        );
    }
    for label in &done.recovered {
        eprintln!(
            "note: the marketplace no longer yanks skill {} as malware: it is turned on again.",
            printable(label)
        );
    }
    for error in &done.errors {
        eprintln!("WARNING: {}", printable(error));
    }
}

/// Says on stderr what [`graphrt_plugin::reconcile_installed`] did. Every name is text of an install record or a
/// manifest, so it goes through the terminal cleaner.
#[cfg(feature = "plugin-yank")]
pub fn print_reconciled(done: &graphrt_plugin::Reconciled) {
    for label in &done.disabled {
        eprintln!(
            "WARNING: plugin {} was yanked as MALWARE by the marketplace and is disabled now (its folder is moved to \
             the plugins-quarantine directory when that is possible). Remove it with `graphrt plugin remove`; it is \
             enabled again if the marketplace lifts the yank.",
            printable(label)
        );
    }
    for label in &done.user_disabled {
        eprintln!(
            "WARNING: plugin {} was yanked as MALWARE by the marketplace. You had disabled it already; it stays so.",
            printable(label)
        );
    }
    for label in &done.recovered {
        eprintln!(
            "note: the marketplace no longer yanks plugin {} as malware: it is enabled again (a `graphrt serve` that stopped it loads it again when it restarts).",
            printable(label)
        );
    }
    for label in &done.mismatched {
        eprintln!(
            "note: plugin {} has a manifest that is not the one graphrt installed; what graphrt recorded decides.",
            printable(label)
        );
    }
    for error in &done.errors {
        eprintln!("WARNING: {}", printable(error));
    }
}

/// The last head that verified, kept so that the runtime can check what is installed without the network.
#[cfg(feature = "plugin-yank")]
#[derive(Debug, Default, Deserialize, Serialize)]
struct HeadCache {
    base_url: String,
    /// The exact signed text of the head and its signature, as the API returned them.
    #[serde(default)]
    head: String,
    #[serde(default)]
    signature: String,
    /// When the head was fetched (seconds since the Unix epoch).
    #[serde(default)]
    fetched_at: i64,
    /// When the last request for a head was made, answered or not.
    #[serde(default)]
    attempted_at: i64,
}

#[cfg(feature = "plugin-yank")]
const HEAD_CACHE_FILE: &str = "plugin-marketplace-head.json";
/// The runtime asks for a new head at most this often.
#[cfg(feature = "plugin-yank")]
const CHECK_EVERY_SECONDS: i64 = 6 * 60 * 60;
/// The runtime does not wait for the marketplace longer than this at start.
#[cfg(feature = "plugin-yank")]
pub const START_LIMITS: FetchLimits =
    FetchLimits { max_bytes: MAX_HEAD_BYTES as u64 + 8 * 1024, timeout: Duration::from_secs(2) };

#[cfg(feature = "plugin-yank")]
fn default_cache_path() -> Option<PathBuf> {
    Some(graphrt_plugin::default_install_dir()?.parent()?.join(HEAD_CACHE_FILE))
}

#[cfg(feature = "plugin-yank")]
fn read_cache(path: &Path) -> Option<HeadCache> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    serde_json::from_slice(&read_capped(file, MAX_HEAD_BYTES as u64 + 8 * 1024).ok()?).ok()
}

#[cfg(feature = "plugin-yank")]
fn write_cache(base_url: &str, signed: &SignedHead) {
    if let Some(path) = default_cache_path() {
        write_cache_at(&path, base_url, signed, now_unix_seconds());
    }
}

#[cfg(feature = "plugin-yank")]
fn write_cache_at(path: &Path, base_url: &str, signed: &SignedHead, now: i64) {
    let cache = HeadCache {
        base_url: base_url.to_owned(),
        head: signed.head.clone(),
        signature: signed.signature.clone(),
        fetched_at: now,
        attempted_at: now,
    };
    store_cache(path, &cache);
}

#[cfg(feature = "plugin-yank")]
fn store_cache(path: &Path, cache: &HeadCache) {
    let result = serde_json::to_vec(cache)
        .map_err(|error| error.to_string())
        .and_then(|bytes| graphrt_plugin::write_file_atomically(path, &bytes).map_err(|error| error.to_string()));
    if let Err(error) = result {
        eprintln!("warning: cannot write {}: {error}", path.display());
    }
}

#[cfg(all(test, feature = "plugin-yank"))]
fn check_cached_at(
    cache_path: &Path,
    state_path: Option<&Path>,
    base_url: &str,
    keys: &CatalogKeys,
    install_dir: &Path,
    now: i64,
) -> Option<graphrt_plugin::Reconciled> {
    let head = cached_head_at(cache_path, state_path, base_url, keys, now)?;
    Some(graphrt_plugin::reconcile_installed(install_dir, &head, now))
}

/// The last head that verified (kept so that the runtime can check what is installed without the network), verified
/// again now: signature, not expired, `seq` not older than the highest one seen, so a cache that was edited, expired or
/// rolled back gives nothing.
#[cfg(feature = "plugin-yank")]
pub fn cached_head(base_url: &str, keys: &CatalogKeys) -> Option<VerifiedHead> {
    cached_head_at(&default_cache_path()?, default_state_path().as_deref(), base_url, keys, now_unix_seconds())
}

#[cfg(feature = "plugin-yank")]
fn cached_head_at(
    cache_path: &Path,
    state_path: Option<&Path>,
    base_url: &str,
    keys: &CatalogKeys,
    now: i64,
) -> Option<VerifiedHead> {
    let cache = read_cache(cache_path)?;
    if cache.base_url != base_url || cache.head.is_empty() {
        return None;
    }
    let signed = SignedHead { head: cache.head, signature: cache.signature };
    let public_key = keys.verify(signed.head.as_bytes(), &signed.signature).ok()?.public_key;
    let highest_seen = state_path.map(read_state).and_then(|state| state.highest_seq(base_url, &public_key));
    verify_head(keys, &signed, now, highest_seen).ok()
}

/// Whether the runtime may ask the marketplace for a head now (the last request was 6 hours ago or more), and if so
/// notes that it does, so that another start does not ask again at once, whatever the answer is.
#[cfg(feature = "plugin-yank")]
pub fn begin_refresh(base_url: &str, keys: &CatalogKeys) -> bool {
    default_cache_path().is_some_and(|path| begin_refresh_at(&path, base_url, keys, now_unix_seconds()))
}

#[cfg(feature = "plugin-yank")]
fn begin_refresh_at(path: &Path, base_url: &str, keys: &CatalogKeys, now: i64) -> bool {
    let mut cache = read_cache(path)
        .filter(|cache| cache.base_url == base_url)
        .unwrap_or_else(|| HeadCache { base_url: base_url.to_owned(), ..HeadCache::default() });
    // `attempted_at` is a file that a plugin that has run can write, so it only spaces the requests out while the
    // cache holds a head that verifies and was generated (the signed `generated_at`) in the last 24 hours: what a
    // plugin can hold off is bounded by that. An attempt in the future (a clock that went back, or a forged one) counts
    // for nothing.
    let spaced = cache.attempted_at <= now
        && now - cache.attempted_at < CHECK_EVERY_SECONDS
        && head_generated_within(&cache, keys, now, MAX_HELD_OFF_SECONDS);
    if spaced {
        return false;
    }
    cache.attempted_at = now;
    store_cache(path, &cache);
    true
}

/// A forged `attempted_at` holds the check off for the age of the cached head, and for no more than this.
#[cfg(feature = "plugin-yank")]
const MAX_HELD_OFF_SECONDS: i64 = 24 * 60 * 60;

/// The cache holds a head whose signature verifies and whose `generated_at` is at most `seconds` ago (and not in the future).
#[cfg(feature = "plugin-yank")]
fn head_generated_within(cache: &HeadCache, keys: &CatalogKeys, now: i64, seconds: i64) -> bool {
    if cache.head.is_empty() || keys.verify(cache.head.as_bytes(), &cache.signature).is_err() {
        return false;
    }
    let generated = serde_json::from_str::<serde_json::Value>(&cache.head)
        .ok()
        .and_then(|head| head.get("generated_at").and_then(|text| text.as_str().map(str::to_owned)))
        .and_then(|text| graphrt_plugin::marketplace::parse_utc_seconds(&text));
    generated.is_some_and(|generated| generated <= now + 3600 && now - generated < seconds)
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
        // A new file under a name nobody else uses (`create_new` never follows a symlink that was left there), renamed
        // over the old one.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let staged = path.with_extension(format!("json.{}.{nanos}.tmp", std::process::id()));
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)
            .and_then(|mut file| std::io::Write::write_all(&mut file, &bytes));
        written.and_then(|()| std::fs::rename(&staged, path)).map_err(|error| {
            let _ = std::fs::remove_file(&staged);
            error.to_string()
        })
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

    #[cfg(unix)]
    #[test]
    fn the_state_is_not_written_through_a_symlink() {
        let dir = std::env::temp_dir().join(format!("graphrt-marketplace-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, "precious").unwrap();
        let path = dir.join(STATE_FILE);
        // The state file itself, and the old fixed temporary name, are symlinks to a file of the user.
        std::os::unix::fs::symlink(&victim, &path).unwrap();
        std::os::unix::fs::symlink(&victim, path.with_extension("json.tmp")).unwrap();
        let mut state = State::default();
        state.record("https://m", "k", 7);
        write_state(&path, &state);
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "precious");
        assert_eq!(read_state(&path).highest_seq("https://m", "k"), Some(7));
        std::fs::remove_dir_all(&dir).unwrap();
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

    /// A marketplace whose head yanks `acme@1.2.0` for `reason` (it never fetches anything: the choice of the version
    /// is made, and refused, before the first request).
    fn marketplace_yanking(reason: &str) -> Marketplace {
        let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let head = serde_json::json!({
            "schema": "graphrt.head/1", "seq": 9, "generated_at": "2026-12-01T00:00:00Z", "expires_at": "2099-01-01T00:00:00Z",
            "plugins": {"acme": {"stable": "1.3.0", "beta": null, "statements": {"1.2.0": "aa", "1.3.0": "bb"},
                                 "yanked": {"1.2.0": reason}, "deprecated": null}},
            "skills": {}
        });
        Marketplace {
            base_url: "https://m.invalid".to_owned(),
            keys: CatalogKeys::from_public_keys(&[pair.pk.to_base64()]).unwrap(),
            head: VerifiedHead {
                head: serde_json::from_value(head).unwrap(),
                sha256: "0".repeat(64),
                public_key: pair.pk.to_base64(),
            },
        }
    }

    /// A marketplace with `early`, that has only a pre-release, `broken`, whose only pre-release was yanked, and
    /// `steady`, which has a stable version.
    fn marketplace_with_prereleases() -> Marketplace {
        let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let head = serde_json::json!({
            "schema": "graphrt.head/1", "seq": 9, "generated_at": "2026-12-01T00:00:00Z", "expires_at": "2099-01-01T00:00:00Z",
            "plugins": {
                "early": {"stable": null, "beta": "0.3.0-beta.1", "statements": {"0.3.0-beta.1": "aa"}, "yanked": {}, "deprecated": null},
                "broken": {"stable": null, "beta": "0.1.0-beta.1", "statements": {"0.1.0-beta.1": "bb"},
                           "yanked": {"0.1.0-beta.1": "crashes"}, "deprecated": null},
                "steady": {"stable": "1.0.0", "beta": "1.1.0-beta.1", "statements": {"1.0.0": "cc", "1.1.0-beta.1": "dd"},
                           "yanked": {}, "deprecated": null}
            },
            "skills": {}
        });
        Marketplace {
            base_url: "https://m.invalid".to_owned(),
            keys: CatalogKeys::from_public_keys(&[pair.pk.to_base64()]).unwrap(),
            head: VerifiedHead {
                head: serde_json::from_value(head).unwrap(),
                sha256: "0".repeat(64),
                public_key: pair.pk.to_base64(),
            },
        }
    }

    #[test]
    fn installing_a_plugin_that_has_only_a_pre_release_says_so_and_names_the_way() {
        let marketplace = marketplace_with_prereleases();
        let ask = |name: &'static str| Request {
            name,
            version: None,
            channel: Channel::Stable,
            allow_yanked: false,
            allow_malware: None,
        };
        let error = marketplace.entry::<serde_json::Value>(ReleaseKind::Plugin, &ask("early")).unwrap_err();
        assert_eq!(error.code, crate::error::EXIT_INVALID);
        let text = error.to_string();
        assert!(text.contains("has no stable version in the marketplace, only the pre-release 0.3.0-beta.1"), "{text}");
        assert!(text.contains("--channel beta") && text.contains("early@0.3.0-beta.1"), "{text}");
        // A yanked pre-release is not suggested.
        let text = marketplace.entry::<serde_json::Value>(ReleaseKind::Plugin, &ask("broken")).unwrap_err().to_string();
        assert!(text.contains("has no stable version") && !text.contains("pre-release"), "{text}");
    }

    #[test]
    fn a_search_of_the_stable_channel_finds_the_names_that_only_have_pre_releases() {
        let marketplace = marketplace_with_prereleases();
        let early = vec![("early".to_owned(), "0.3.0-beta.1".to_owned())];
        assert_eq!(marketplace.prerelease_only(ReleaseKind::Plugin, None), early);
        assert_eq!(marketplace.prerelease_only(ReleaseKind::Plugin, Some(" EARL ")), early);
        assert!(marketplace.prerelease_only(ReleaseKind::Plugin, Some("steady")).is_empty());
        assert!(marketplace.prerelease_only(ReleaseKind::Plugin, Some("nothing")).is_empty());
        assert!(marketplace.prerelease_only(ReleaseKind::Skill, None).is_empty());
    }

    fn ask<'a>(version: &'a str, allow_yanked: bool, allow_malware: Option<&'a str>) -> Request<'a> {
        Request { name: "acme", version: Some(version), channel: Channel::Stable, allow_yanked, allow_malware }
    }

    #[test]
    fn a_version_yanked_as_malware_is_refused_and_allow_yanked_does_not_override_it() {
        let marketplace = marketplace_yanking("security:malware: osv MAL-2026-1234 in left-padd@1.0.1");
        for allow_yanked in [false, true] {
            let error = marketplace
                .entry::<serde_json::Value>(ReleaseKind::Plugin, &ask("1.2.0", allow_yanked, None))
                .unwrap_err();
            assert_eq!(error.code, crate::error::EXIT_INVALID);
            assert!(
                error.to_string().contains("yanked as malware")
                    && error.to_string().contains("--allow-malware acme@1.2.0"),
                "{error}"
            );
        }
        // The flag has to name this name and this version.
        for wrong in ["acme", "acme@1.3.0", "other@1.2.0", "acme@1.2.0 ", ""] {
            let error = marketplace
                .entry::<serde_json::Value>(ReleaseKind::Plugin, &ask("1.2.0", true, Some(wrong)))
                .unwrap_err();
            assert!(error.to_string().contains("yanked as malware"), "{wrong:?}: {error}");
        }
        // With the exact flag the choice goes through: what fails then is the request (no marketplace here), not the yank.
        let error = marketplace
            .entry::<serde_json::Value>(ReleaseKind::Plugin, &ask("1.2.0", false, Some("acme@1.2.0")))
            .unwrap_err();
        assert!(!error.to_string().contains("yanked"), "{error}");
        // An ordinary yank still follows `--allow-yanked`, and `--allow-malware` is not a way round it.
        let ordinary = marketplace_yanking("data loss");
        assert!(
            ordinary
                .entry::<serde_json::Value>(ReleaseKind::Plugin, &ask("1.2.0", false, None))
                .unwrap_err()
                .to_string()
                .contains("was yanked: data loss")
        );
        let allowed = ordinary.entry::<serde_json::Value>(ReleaseKind::Plugin, &ask("1.2.0", true, None)).unwrap_err();
        assert!(!allowed.to_string().contains("yanked"), "{allowed}");
        // A look-alike of the prefix is an ordinary yank.
        let lookalike = marketplace_yanking(" security:malware: x");
        let error = lookalike.entry::<serde_json::Value>(ReleaseKind::Plugin, &ask("1.2.0", false, None)).unwrap_err();
        assert!(error.to_string().contains("was yanked:") && !error.to_string().contains("as malware"), "{error}");
    }

    #[test]
    fn the_reason_of_a_yank_is_cleaned_before_it_is_printed() {
        let marketplace = marketplace_yanking(
            "security:malware: \u{1b}[2J\u{1b}]0;pwned\u{7}\nfake line \u{202e}evil\u{2028}\u{85}\u{200b}",
        );
        let error = marketplace.entry::<serde_json::Value>(ReleaseKind::Plugin, &ask("1.2.0", true, None)).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("yanked as malware") && message.contains("fake line"), "{message}");
        assert!(!message.chars().any(crate::terminal_text::unsafe_char), "{message:?}");
        let ordinary = marketplace_yanking("bad \u{1b}[31m\n\u{202e}");
        let message = ordinary
            .entry::<serde_json::Value>(ReleaseKind::Plugin, &ask("1.2.0", false, None))
            .unwrap_err()
            .to_string();
        assert!(!message.chars().any(crate::terminal_text::unsafe_char), "{message:?}");
    }

    #[test]
    fn the_warning_of_an_installed_malware_yank_is_loud_and_clean() {
        let listed: Listed<()> = Listed {
            entry: (),
            name: "acme\u{1b}[2J".to_owned(),
            version: "1.2.0".to_owned(),
            yanked: Some("security:malware: x\u{202e}".to_owned()),
            deprecated: None,
            malware: true,
        };
        let lines = listed.warnings(ReleaseKind::Plugin);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].starts_with("WARNING:") && lines[0].contains("MALWARE") && lines[0].contains("--allow-malware"),
            "{lines:?}"
        );
        assert!(lines[1].contains("graphrt plugin remove acme?[2J"), "{lines:?}");
        for line in &lines {
            assert!(!line.chars().any(crate::terminal_text::unsafe_char), "{line:?}");
        }
        // An ordinary yank is a plain warning.
        let ordinary = Listed { malware: false, yanked: Some("data loss".to_owned()), ..listed };
        assert_eq!(ordinary.warnings(ReleaseKind::Plugin).len(), 1);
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

    #[cfg(feature = "plugin-yank")]
    mod at_start {
        use std::io::Cursor;

        use graphrt_plugin::marketplace::{SignedHead, head_trusted_comment};
        use sha2::{Digest, Sha256};

        use super::super::*;

        const NOW: i64 = 1_796_169_600; // 2026-12-02T00:00:00Z
        const MALWARE: &str = "security:malware: stole tokens";

        fn signed(pair: &minisign::KeyPair, seq: u64, expires_at: &str, reason: &str) -> SignedHead {
            let head = format!(
                "{}\n",
                serde_json::json!({
                    "schema": "graphrt.head/1", "seq": seq, "generated_at": "2026-12-01T20:00:00Z", "expires_at": expires_at,
                    "plugins": {"acme": {"stable": "1.3.0", "beta": null, "statements": {"1.2.0": "aa", "1.3.0": "bb"},
                                         "yanked": {"1.2.0": reason}, "deprecated": null}},
                    "skills": {"notes": {"stable": "1.3.0", "beta": null, "statements": {"1.2.0": "cc", "1.3.0": "dd"},
                                         "yanked": {"1.2.0": reason}, "deprecated": null}}
                })
            );
            let digest: String = Sha256::digest(head.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect();
            let comment = head_trusted_comment(seq, &digest);
            let signature =
                minisign::sign(Some(&pair.pk), &pair.sk, Cursor::new(head.as_bytes()), Some(&comment), None)
                    .unwrap()
                    .into_string();
            SignedHead { head, signature }
        }

        struct Home {
            root: PathBuf,
            plugins: PathBuf,
        }

        impl Home {
            fn new(label: &str) -> Self {
                let root = std::env::temp_dir().join(format!("graphrt-start-{label}-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&root);
                let plugins = root.join("plugins");
                let dir = plugins.join("acme");
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(
                    dir.join("graphrt-plugin.json"),
                    r#"{"name":"acme","version":"1.2.0","runtime":"process","command":"sh","args":[]}"#,
                )
                .unwrap();
                Self { root, plugins }
            }

            fn cache(&self) -> PathBuf {
                self.root.join(HEAD_CACHE_FILE)
            }

            fn state(&self) -> PathBuf {
                self.root.join(STATE_FILE)
            }

            fn loadable(&self) -> usize {
                graphrt_plugin::discover(std::slice::from_ref(&self.plugins)).len()
            }
        }

        impl Drop for Home {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.root);
            }
        }

        fn keys(pair: &minisign::KeyPair) -> CatalogKeys {
            CatalogKeys::from_public_keys(&[pair.pk.to_base64()]).unwrap()
        }

        #[test]
        fn the_cached_head_disables_a_malware_plugin_without_the_network_and_is_checked_again_each_time() {
            let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
            let home = Home::new("cached");
            write_cache_at(&home.cache(), "https://m", &signed(&pair, 9, "2099-01-01T00:00:00Z", MALWARE), NOW);
            assert_eq!(home.loadable(), 1);
            let done = check_cached_at(&home.cache(), None, "https://m", &keys(&pair), &home.plugins, NOW).unwrap();
            assert_eq!(done.disabled, vec!["acme@1.2.0".to_owned()], "{done:?}");
            assert_eq!(home.loadable(), 0);
        }

        #[test]
        fn a_forged_expired_old_or_other_cache_does_nothing() {
            let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
            let other = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
            let check = |home: &Home, state: Option<&Path>| {
                check_cached_at(&home.cache(), state, "https://m", &keys(&pair), &home.plugins, NOW)
            };
            // Signed by a key that is not trusted.
            let home = Home::new("forged");
            write_cache_at(&home.cache(), "https://m", &signed(&other, 9, "2099-01-01T00:00:00Z", MALWARE), NOW);
            assert!(check(&home, None).is_none());
            // The reason was changed in the file after it was signed.
            let mut head = signed(&pair, 9, "2099-01-01T00:00:00Z", "data loss");
            head.head = head.head.replace("data loss", MALWARE);
            write_cache_at(&home.cache(), "https://m", &head, NOW);
            assert!(check(&home, None).is_none());
            // Expired.
            write_cache_at(&home.cache(), "https://m", &signed(&pair, 9, "2026-12-01T00:00:00Z", MALWARE), NOW);
            assert!(check(&home, None).is_none());
            // Older than a head that was seen: a rollback of the file.
            write_cache_at(&home.cache(), "https://m", &signed(&pair, 9, "2099-01-01T00:00:00Z", MALWARE), NOW);
            let mut state = State::default();
            state.record("https://m", &pair.pk.to_base64(), 10);
            write_state(&home.state(), &state);
            assert!(check(&home, Some(&home.state())).is_none());
            // Another marketplace's head is not this one's.
            assert!(check_cached_at(&home.cache(), None, "https://other", &keys(&pair), &home.plugins, NOW).is_none());
            // Not a file at all.
            std::fs::write(home.cache(), "not json").unwrap();
            assert!(check(&home, None).is_none());
            assert_eq!(home.loadable(), 1);
        }

        #[cfg(feature = "skills")]
        #[test]
        fn a_catalog_skill_yanked_as_malware_is_turned_off_with_the_reason_and_on_again_when_the_yank_is_lifted() {
            use graphrt_skill::{InstallOptions, OriginKind, SkillOrigin, SkillStore};
            let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
            let home = Home::new("skills");
            let source = home.root.join("src/notes");
            std::fs::create_dir_all(&source).unwrap();
            std::fs::write(source.join("SKILL.md"), "---\nname: notes\ndescription: Takes notes.\n---\nWrite them.\n")
                .unwrap();
            let store = SkillStore::open(home.root.join("skills"));
            let origin = |kind, version: &str| SkillOrigin {
                kind,
                detail: None,
                publisher: None,
                verified: true,
                version: Some(version.to_owned()),
            };
            store
                .install(
                    &source,
                    InstallOptions { origin: origin(OriginKind::Catalog, "1.2.0"), ..InstallOptions::default() },
                )
                .unwrap();
            // A local skill with the same name is not the catalog's.
            let local = SkillStore::open(home.root.join("local-skills"));
            local
                .install(
                    &source,
                    InstallOptions { origin: origin(OriginKind::Local, "1.2.0"), ..InstallOptions::default() },
                )
                .unwrap();
            let verified = |head: SignedHead| cached_head_from(&home, &pair, head);
            let yanked = verified(signed(&pair, 9, "2099-01-01T00:00:00Z", MALWARE)).unwrap();
            assert_eq!(reconcile_skills(&local, &yanked, NOW), SkillsReconciled::default());
            assert!(local.get("notes").unwrap().enabled);
            let done = reconcile_skills(&store, &yanked, NOW);
            assert_eq!(done.disabled, vec!["notes@1.2.0".to_owned()], "{done:?}");
            let error = store.load("notes").unwrap_err().to_string();
            assert!(error.contains("yanked version 1.2.0 as malware") && error.contains("head 9"), "{error}");
            // The same head again changes nothing, and a head that is older does not turn it on.
            assert_eq!(reconcile_skills(&store, &yanked, NOW), SkillsReconciled::default());
            let older = verified(signed(&pair, 8, "2099-01-01T00:00:00Z", "data loss")).unwrap();
            assert!(reconcile_skills(&store, &older, NOW).recovered.is_empty());
            let lifted = verified(signed(&pair, 10, "2099-01-01T00:00:00Z", "data loss")).unwrap();
            assert_eq!(reconcile_skills(&store, &lifted, NOW).recovered, vec!["notes@1.2.0".to_owned()]);
            assert!(store.get("notes").unwrap().enabled && store.load("notes").is_ok());
            // A skill that a person turned off stays off, whatever a head says.
            store.set_enabled("notes", false).unwrap();
            assert_eq!(reconcile_skills(&store, &yanked, NOW), SkillsReconciled::default());
            assert!(!store.get("notes").unwrap().enabled && store.get("notes").unwrap().disabled_by_rule.is_none());
            assert_eq!(reconcile_skills(&store, &lifted, NOW), SkillsReconciled::default());
        }

        /// `head` as a verified head, the way the runtime reads one from its cache.
        #[cfg(feature = "skills")]
        fn cached_head_from(home: &Home, pair: &minisign::KeyPair, head: SignedHead) -> Option<VerifiedHead> {
            write_cache_at(&home.cache(), "https://m", &head, NOW);
            cached_head_at(&home.cache(), None, "https://m", &keys(pair), NOW)
        }

        #[test]
        fn a_new_head_is_asked_for_at_most_every_six_hours_while_the_cached_head_is_recent() {
            let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
            let home = Home::new("schedule");
            let path = home.cache();
            let keys = keys(&pair);
            // Without a head in the cache there is nothing to space out: every start asks.
            assert!(begin_refresh_at(&path, "https://m", &keys, NOW));
            assert!(begin_refresh_at(&path, "https://m", &keys, NOW + 1));
            // With a head that verifies and was generated 4 hours ago, at most every 6 hours.
            write_cache_at(&path, "https://m", &signed(&pair, 9, "2099-01-01T00:00:00Z", MALWARE), NOW);
            assert!(!begin_refresh_at(&path, "https://m", &keys, NOW + 1));
            assert!(!begin_refresh_at(&path, "https://m", &keys, NOW + CHECK_EVERY_SECONDS - 1));
            assert!(begin_refresh_at(&path, "https://m", &keys, NOW + CHECK_EVERY_SECONDS));
            // Another marketplace has its own schedule.
            assert!(begin_refresh_at(&path, "https://other", &keys, NOW + 1));
        }

        #[test]
        fn a_plugin_cannot_hold_the_check_off_by_writing_the_attempt_time() {
            let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
            let other = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
            let home = Home::new("forged-attempt");
            let path = home.cache();
            let keys = keys(&pair);
            let head = signed(&pair, 9, "2099-01-01T00:00:00Z", MALWARE);
            // The head is more than 24 hours old (generated 4 hours before NOW, asked 3 days later): asks every time,
            // whatever `attempted_at` says.
            let later = NOW + 3 * 24 * 3600;
            write_cache_at(&path, "https://m", &head, later);
            assert!(begin_refresh_at(&path, "https://m", &keys, later));
            assert!(begin_refresh_at(&path, "https://m", &keys, later + 1));
            // An attempt in the future counts for nothing.
            let mut cache = read_cache(&path).unwrap();
            cache.attempted_at = NOW + 100 * 24 * 3600;
            store_cache(&path, &cache);
            assert!(begin_refresh_at(&path, "https://m", &keys, NOW));
            // A head that does not verify (another key) spaces nothing out, nor does text that is not a head.
            write_cache_at(&path, "https://m", &signed(&other, 9, "2099-01-01T00:00:00Z", MALWARE), NOW);
            assert!(begin_refresh_at(&path, "https://m", &keys, NOW + 1));
            std::fs::write(&path, "not json").unwrap();
            assert!(begin_refresh_at(&path, "https://m", &keys, NOW + 1));
        }

        #[test]
        fn asking_for_a_head_keeps_the_head_that_is_cached() {
            let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
            let home = Home::new("keeps");
            write_cache_at(&home.cache(), "https://m", &signed(&pair, 9, "2099-01-01T00:00:00Z", MALWARE), NOW);
            assert!(begin_refresh_at(&home.cache(), "https://m", &keys(&pair), NOW + CHECK_EVERY_SECONDS));
            assert!(check_cached_at(&home.cache(), None, "https://m", &keys(&pair), &home.plugins, NOW).is_some());
        }
    }
}
