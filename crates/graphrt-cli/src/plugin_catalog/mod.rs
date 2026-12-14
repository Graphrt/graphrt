//! The graphrt-plugins catalog: `graphrt plugin install <name>[@version]` and
//! `graphrt plugin search`.
//!
//! The catalog is the `catalog` release of github.com/Graphrt/graphrt-plugins:
//! an `index.json` (see [`index`]) listing every published plugin with its
//! tarball URL, sha256 and status labels. Installing by name:
//!
//! The marketplace (plugins.graphrt.com, see [`marketplace`]) is read first:
//! every published version, verified against its signed head. When it cannot
//! be reached, the static index below is used. With `--index` or
//! `$GRAPHRT_PLUGIN_INDEX` only the static index is.
//!
//! 1. reads the index (`--index`, `$GRAPHRT_PLUGIN_INDEX` or [`DEFAULT_INDEX_URL`])
//!    and its minisign signature (`<index>.minisig`), checks the signature
//!    against the trusted catalog key before the index is parsed (see `trust`),
//!    and refuses an index older than one already used (see `freshness`);
//! 2. picks the latest version, or the exact one asked for;
//! 3. prints the status and ToS risk, and stops unless `--yes` was given when
//!    the plugin is experimental or its ToS risk is high;
//! 4. downloads the tarball over https (or from a local file when the index is
//!    local), capped in size and time, and checks its sha256 against the
//!    verified index (the build of the running platform when the entry lists
//!    `platforms`, an error when that platform has none);
//! 5. extracts it into a scratch directory, refusing unsafe entries;
//! 6. installs the extracted `<name>/` directory exactly like a local directory
//!    install (manifest validation, checksums, staged copy, remove-then-rename).

// The index, the download and the extraction live in `graphrt_plugin::catalog`, which Graphrt Desktop uses too.
pub use graphrt_plugin::catalog::index;
#[cfg(feature = "plugins")]
pub use graphrt_plugin::catalog::{archive, fetch, freshness};
#[cfg(feature = "plugins")]
pub mod marketplace;
#[cfg(all(feature = "plugins", feature = "skills"))]
pub mod skills;
#[cfg(feature = "plugins")]
mod trust;

#[cfg(feature = "plugin-yank")]
pub use installer::trust_keys;
#[cfg(feature = "plugins")]
pub use installer::{CatalogInstall, install_from_catalog, search_catalog};
#[cfg(feature = "plugins")]
pub use trust::{INDEX_KEY_ENV, TrustOptions};

/// How long reading a signature or a public key file may take.
#[cfg(feature = "plugins")]
const SIGNATURE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// The published catalog index.
pub const DEFAULT_INDEX_URL: &str = "https://github.com/Graphrt/graphrt-plugins/releases/download/catalog/index.json";

/// Environment variable overriding [`DEFAULT_INDEX_URL`] (`--index` wins over it).
pub const INDEX_ENV: &str = "GRAPHRT_PLUGIN_INDEX";

/// The index location to use: `--index`, then `$GRAPHRT_PLUGIN_INDEX`, then the default.
pub fn index_location_text(index_flag: Option<&str>) -> String {
    if let Some(flag) = index_flag {
        return flag.to_owned();
    }
    match std::env::var(INDEX_ENV) {
        Ok(value) if !value.trim().is_empty() => value,
        _ => DEFAULT_INDEX_URL.to_owned(),
    }
}

#[cfg(feature = "plugins")]
mod installer {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use sha2::{Digest, Sha256};

    use super::archive::{ExtractLimits, extract_tar_gz};
    use super::fetch::{FetchLimits, Location, fetch_bytes, parse_index_location, parse_tarball_location};
    use super::freshness::SignedIndex;
    use super::index::{
        Artifact, CatalogEntry, CatalogIndex, PluginSpec, host_platform_key, parse_index, printable, search_entries,
        select_entry,
    };
    use graphrt_plugin::marketplace::{Channel, ReleaseKind};

    use super::marketplace::{CatalogChoice, Listed, Marketplace, OpenError, Request};
    use super::trust::{IndexTrust, TrustOptions};
    use crate::error::CliError;

    /// The index lists every plugin with its node schemas: a few MiB at most.
    const INDEX_LIMITS: FetchLimits = FetchLimits { max_bytes: 32 * 1024 * 1024, timeout: Duration::from_secs(60) };
    /// Plugin tarballs bundle their npm dependencies (a few MiB today).
    const MAX_TARBALL_BYTES: u64 = 256 * 1024 * 1024;
    const TARBALL_TIMEOUT: Duration = Duration::from_secs(300);
    const EXTRACT_LIMITS: ExtractLimits = ExtractLimits { max_total_bytes: 1024 * 1024 * 1024, max_entries: 100_000 };
    const DESCRIPTION_WIDTH: usize = 72;

    /// What `graphrt plugin install <name>` was asked for.
    #[derive(Debug)]
    pub struct CatalogInstall<'a> {
        pub spec: PluginSpec,
        /// `--index`, if given.
        pub index: Option<&'a str>,
        /// `--marketplace`, if given.
        pub marketplace: Option<&'a str>,
        /// `--channel` (the marketplace's `stable` or `beta`).
        pub channel: Channel,
        /// `--allow-yanked`: install a pinned yanked version (with a warning).
        pub allow_yanked: bool,
        /// `--allow-malware`: the one `name@version` to install although it was yanked as malware.
        pub allow_malware: Option<&'a str>,
        /// `--index-key` and `--allow-unsigned-index`.
        pub trust: TrustOptions<'a>,
        /// `--yes`: install experimental and high-ToS-risk plugins without stopping.
        pub assume_yes: bool,
        /// `--approve-permissions`: install although the version asks for more permissions than were approved.
        pub approve_permissions: crate::plugin_approval::Consent,
    }

    /// Install a catalog plugin into `<install_root>/<name>`, printing its labels to `out`.
    ///
    /// # Errors
    /// Usage errors (exit 2) for a bad index location, an unknown name or version
    /// and a missing `--yes`; failures (exit 1) for download, checksum,
    /// extraction and install problems.
    pub fn install_from_catalog(
        request: &CatalogInstall<'_>,
        install_root: &Path,
        out: &mut impl Write,
    ) -> Result<graphrt_plugin::LoadedManifest, CliError> {
        if let Some(marketplace) = open_marketplace(request.marketplace, request.index, request.trust)? {
            #[cfg(feature = "plugin-yank")]
            marketplace.apply_to_installed(install_root);
            let ask = Request {
                name: &request.spec.name,
                version: request.spec.version.as_deref(),
                channel: request.channel,
                allow_yanked: request.allow_yanked,
                allow_malware: request.allow_malware,
            };
            let listed: Listed<CatalogEntry> = marketplace.entry(ReleaseKind::Plugin, &ask)?;
            listed.warn(ReleaseKind::Plugin);
            return install_entry(
                &listed.entry,
                &marketplace.location(),
                request.assume_yes,
                &request.approve_permissions,
                install_root,
                out,
                #[cfg(feature = "plugin-yank")]
                graphrt_plugin::InstallSource::Marketplace,
            );
        }
        warn_static_channel(request.channel);
        let index_location = resolve_index_location(request.index)?;
        let catalog = load_index(&index_location, request.trust)?;
        let entry = select_entry(&catalog, &request.spec).map_err(|error| CliError::usage(error.to_string()))?;
        install_entry(
            entry,
            &index_location,
            request.assume_yes,
            &request.approve_permissions,
            install_root,
            out,
            #[cfg(feature = "plugin-yank")]
            graphrt_plugin::InstallSource::Catalog,
        )
    }

    /// The keys the marketplace at `base_url` is verified with (the built-in ones, or the one `$GRAPHRT_PLUGIN_INDEX_KEY` names).
    #[cfg(feature = "plugin-yank")]
    pub fn trust_keys(
        base_url: &str,
        trust: TrustOptions<'_>,
    ) -> Result<graphrt_plugin::catalog_signature::CatalogKeys, CliError> {
        let trust = IndexTrust::resolve(trust, &Location::Https(base_url.to_owned()))?;
        trust.keys().cloned().ok_or_else(|| CliError::usage("a marketplace is always signed"))
    }

    /// The static index has no channels: a beta request gets its stable versions.
    pub(crate) fn warn_static_channel(channel: Channel) {
        if channel == Channel::Beta {
            eprintln!("note: the static catalog index has no beta channel; using its stable versions");
        }
    }

    /// The marketplace to read, verified, or `None` for the static index (it
    /// was not chosen, or the default one is unavailable: a note on stderr).
    pub(crate) fn open_marketplace(
        marketplace_flag: Option<&str>,
        index_flag: Option<&str>,
        trust: TrustOptions<'_>,
    ) -> Result<Option<Marketplace>, CliError> {
        let CatalogChoice::Marketplace { base_url, explicit } =
            super::marketplace::choose(marketplace_flag, index_flag)
        else {
            return Ok(None);
        };
        let trust = IndexTrust::resolve(trust, &Location::Https(base_url.clone()))?;
        let Some(keys) = trust.keys() else {
            return Err(CliError::usage("a marketplace is always signed; `--allow-unsigned-index` needs `--index`"));
        };
        match Marketplace::open(&base_url, keys.clone()) {
            Ok(marketplace) => Ok(Some(marketplace)),
            Err(OpenError::Unavailable(reason)) if !explicit => {
                eprintln!(
                    "note: the plugin marketplace is not available ({}); using the static catalog index",
                    printable(&reason)
                );
                Ok(None)
            }
            Err(OpenError::Unavailable(reason)) => Err(CliError::failed(printable(&format!("{base_url}: {reason}")))),
            Err(OpenError::Refused(error)) => Err(error),
        }
    }

    /// Labels, confirmation, download and install of one verified entry.
    fn install_entry(
        entry: &CatalogEntry,
        index_location: &Location,
        assume_yes: bool,
        approve_permissions: &crate::plugin_approval::Consent,
        install_root: &Path,
        out: &mut impl Write,
        #[cfg(feature = "plugin-yank")] source: graphrt_plugin::InstallSource,
    ) -> Result<graphrt_plugin::LoadedManifest, CliError> {
        print_labels(entry, out)?;
        require_confirmation(entry, assume_yes)?;
        let tarball = download_verified_tarball(entry, index_location)?;
        let scratch = ScratchDir::create()?;
        let label = format!("{} {}", entry.name, entry.version);
        extract_tar_gz(&tarball, scratch.path(), EXTRACT_LIMITS).map_err(|error| tarball_failure(&label, error))?;
        let plugin_dir = staged_plugin_dir(scratch.path(), entry)?;
        let review = crate::plugin_approval::reviewer(install_root, approve_permissions);
        let installed = graphrt_plugin::install_from_dir_with(&plugin_dir, install_root, &review)
            .map_err(|error| tarball_failure(&label, error))?;
        #[cfg(feature = "plugin-yank")]
        record_install(entry, &tarball, install_root, index_location, source);
        Ok(installed)
    }

    /// Writes what was installed where graphrt keeps its own state (not in the plugin's folder): the identity of the
    /// installed version that a later yank is matched against. A failure is a warning: the plugin is installed, and
    /// would be identified by its manifest the first time it is checked.
    #[cfg(feature = "plugin-yank")]
    fn record_install(
        entry: &CatalogEntry,
        tarball: &[u8],
        install_root: &Path,
        origin: &Location,
        source: graphrt_plugin::InstallSource,
    ) {
        let Some(state) = graphrt_plugin::PluginState::beside(install_root) else { return };
        let install = graphrt_plugin::InstallRecord {
            name: entry.name.clone(),
            version: entry.version.clone(),
            sha256: Some(Sha256::digest(tarball).iter().map(|byte| format!("{byte:02x}")).collect()),
            source,
            origin: Some(origin.to_string()),
            time: graphrt_plugin::format_utc_seconds(graphrt_plugin::marketplace::now_unix_seconds()),
        };
        if let Err(error) = state.record_install(&entry.name, install) {
            eprintln!("warning: cannot record the install of {} in {}: {error}", entry.name, state.dir().display());
        }
    }

    /// A failure whose message may quote the tarball's contents (entry paths,
    /// manifest fields). The sha256 only proves the tarball is the one the
    /// index lists, not that its author is benign, so the message is made
    /// printable like every index string.
    fn tarball_failure(label: &str, error: impl std::fmt::Display) -> CliError {
        CliError::failed(printable(&format!("{label}: {error}")))
    }

    /// Print the latest version of every catalog plugin matching `query`.
    ///
    /// # Errors
    /// As for [`install_from_catalog`]'s index handling, plus output errors.
    pub fn search_catalog(
        query: Option<&str>,
        index_flag: Option<&str>,
        marketplace_flag: Option<&str>,
        channel: Channel,
        trust: TrustOptions<'_>,
        out: &mut impl Write,
    ) -> Result<(), CliError> {
        let mut prereleases: Vec<(String, String)> = Vec::new();
        let from_marketplace: Option<Vec<Listed<CatalogEntry>>> =
            match open_marketplace(marketplace_flag, index_flag, trust)? {
                Some(marketplace) => {
                    #[cfg(feature = "plugin-yank")]
                    if let Some(install_dir) = graphrt_plugin::default_install_dir() {
                        marketplace.apply_to_installed(&install_dir);
                    }
                    if channel == Channel::Stable {
                        prereleases = marketplace.prerelease_only(ReleaseKind::Plugin, query);
                    }
                    Some(marketplace.search(ReleaseKind::Plugin, query, channel)?)
                }
                None => None,
            };
        let catalog;
        let matches: Vec<(&CatalogEntry, Option<&str>)> = match &from_marketplace {
            Some(listed) => listed.iter().map(|listed| (&listed.entry, listed.deprecated.as_deref())).collect(),
            None => {
                warn_static_channel(channel);
                catalog = load_index(&resolve_index_location(index_flag)?, trust)?;
                search_entries(&catalog, query).into_iter().map(|entry| (entry, None)).collect()
            }
        };
        let write_error = |error: std::io::Error| CliError::failed(error.to_string());
        // The stable channel does not list a plugin that only has pre-releases: say where it is.
        for (name, version) in &prereleases {
            eprintln!(
                "note: {} has no stable version, only the pre-release {}: add `--channel beta` to list it, or install it with `graphrt plugin install {}@{}`",
                printable(name),
                printable(version),
                printable(name),
                printable(version)
            );
        }
        if matches.is_empty() {
            let message = match query {
                Some(query) => format!("no catalog plugins match `{query}`"),
                None => "the plugin catalog is empty".to_owned(),
            };
            return writeln!(out, "{message}").map_err(write_error);
        }
        writeln!(out, "{:24}  {:10}  {:12}  DESCRIPTION", "NAME", "VERSION", "STATUS").map_err(write_error)?;
        for (entry, deprecated) in matches {
            let description = match deprecated {
                Some(reason) => printable(&format!("DEPRECATED: {reason}")),
                None => entry.one_line_description(DESCRIPTION_WIDTH),
            };
            writeln!(out, "{:24}  {:10}  {:12}  {description}", entry.name, entry.version, entry.status_label())
                .map_err(write_error)?;
        }
        Ok(())
    }

    fn resolve_index_location(index_flag: Option<&str>) -> Result<Location, CliError> {
        parse_index_location(&super::index_location_text(index_flag)).map_err(CliError::usage)
    }

    /// Read the index, check its signature, and only then parse it. A signed
    /// index must also not be older than the newest one already accepted.
    fn load_index(location: &Location, trust: TrustOptions<'_>) -> Result<CatalogIndex, CliError> {
        let trust = IndexTrust::resolve(trust, location)?;
        let index_bytes = fetch_bytes(location, INDEX_LIMITS).map_err(CliError::failed)?;
        let verified = trust.check(location, &index_bytes)?;
        let catalog = parse_index(&index_bytes).map_err(|error| CliError::failed(format!("{location}: {error}")))?;
        if let (Some(verified), Some(state_path)) = (verified, super::freshness::default_state_path()) {
            let generated_at = catalog.generated_at.as_ref().and_then(serde_json::Value::as_str);
            let signed = SignedIndex { location: &location.identity(), public_key: &verified.public_key };
            super::freshness::check_and_record(&state_path, signed, generated_at)
                .map_err(|error| CliError::failed(printable(&format!("{location}: {error}"))))?;
        }
        Ok(catalog)
    }

    fn print_labels(entry: &CatalogEntry, out: &mut impl Write) -> Result<(), CliError> {
        let write_error = |error: std::io::Error| CliError::failed(error.to_string());
        writeln!(
            out,
            "{} {}: status {}, ToS risk {}",
            entry.name,
            entry.version,
            entry.status_label(),
            entry.tos_risk_label()
        )
        .map_err(write_error)?;
        if let Some(reason) = entry.status_reason.as_deref().filter(|reason| !reason.trim().is_empty()) {
            writeln!(out, "  {}", printable(reason.trim())).map_err(write_error)?;
        }
        if let Some(warning) = entry.warning.as_deref().filter(|warning| !warning.trim().is_empty()) {
            eprintln!("warning: {}: {}", entry.name, printable(warning.trim()));
        }
        Ok(())
    }

    /// graphrt has no interactive prompt, so the confirmation is always `--yes`.
    fn require_confirmation(entry: &CatalogEntry, assume_yes: bool) -> Result<(), CliError> {
        let reasons = entry.confirmation_reasons();
        if assume_yes || reasons.is_empty() {
            return Ok(());
        }
        Err(CliError::usage(format!(
            "`{}` {} needs confirmation: {}; re-run with `--yes` to install it anyway (there is no interactive prompt)",
            entry.name,
            entry.version,
            reasons.join("; ")
        )))
    }

    /// Download the entry's tarball for this platform and check its sha256.
    fn download_verified_tarball(entry: &CatalogEntry, index_location: &Location) -> Result<Vec<u8>, CliError> {
        let label = format!("{} {}", entry.name, entry.version);
        let artifact = entry.artifact_for(host_platform_key().as_deref()).map_err(CliError::failed)?;
        let location = parse_tarball_location(artifact.tarball_url, index_location)
            .map_err(|error| CliError::failed(format!("{label}: {error}")))?;
        let max_bytes = tarball_size_limit(&label, artifact)?;
        let tarball = fetch_bytes(&location, FetchLimits { max_bytes, timeout: TARBALL_TIMEOUT })
            .map_err(|error| CliError::failed(format!("{label}: {error}")))?;
        verify_sha256(&tarball, &label, artifact)?;
        Ok(tarball)
    }

    /// The catalog's `size_bytes` when declared (a larger download is refused),
    /// never more than [`MAX_TARBALL_BYTES`].
    fn tarball_size_limit(label: &str, artifact: Artifact<'_>) -> Result<u64, CliError> {
        match artifact.size_bytes {
            Some(declared) if declared > MAX_TARBALL_BYTES => Err(CliError::failed(format!(
                "{label}: the catalog declares a {declared}-byte tarball, more than the {MAX_TARBALL_BYTES}-byte limit"
            ))),
            Some(declared) => Ok(declared),
            None => Ok(MAX_TARBALL_BYTES),
        }
    }

    fn verify_sha256(tarball: &[u8], label: &str, artifact: Artifact<'_>) -> Result<(), CliError> {
        let expected = artifact.sha256.trim();
        let actual: String = Sha256::digest(tarball).iter().map(|byte| format!("{byte:02x}")).collect();
        if expected.len() != 64 || !actual.eq_ignore_ascii_case(expected) {
            return Err(CliError::failed(format!(
                "{label}: sha256 mismatch: the catalog lists `{}`, the download is `{actual}`; refusing to install",
                printable(expected)
            )));
        }
        Ok(())
    }

    /// The tarball's top-level `<name>/` directory, whose manifest must match the entry.
    fn staged_plugin_dir(scratch: &Path, entry: &CatalogEntry) -> Result<PathBuf, CliError> {
        let plugin_dir = scratch.join(&entry.name);
        let staged = graphrt_plugin::LoadedManifest::from_dir(&plugin_dir).map_err(|error| {
            let label = format!("{} {}", entry.name, entry.version);
            tarball_failure(
                &label,
                format!("the tarball has no usable top-level `{}/` plugin directory: {error}", entry.name),
            )
        })?;
        if staged.manifest.name != entry.name || staged.manifest.version != entry.version {
            return Err(CliError::failed(format!(
                "{} {}: the tarball holds `{}` {} instead",
                entry.name,
                entry.version,
                staged.manifest.name,
                printable(&staged.manifest.version)
            )));
        }
        Ok(plugin_dir)
    }

    /// A fresh temporary directory, removed on drop.
    struct ScratchDir(PathBuf);

    impl ScratchDir {
        /// A new directory, never an existing one, owner-only on Unix: the
        /// extracted files are checksum-verified and then copied, so another
        /// local user able to write here (a shared `/tmp` under a permissive
        /// umask) could swap a file between the two.
        fn create() -> Result<Self, CliError> {
            graphrt_core::private_fs::create_fresh_temp_dir("graphrt-catalog")
                .map(Self)
                .map_err(|error| CliError::failed(format!("cannot create a catalog scratch directory: {error}")))
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            if let Err(error) = std::fs::remove_dir_all(&self.0) {
                eprintln!("warning: cannot remove {}: {error}", self.0.display());
            }
        }
    }

    #[cfg(all(test, unix))]
    mod tests {
        use std::os::unix::fs::PermissionsExt;

        use super::ScratchDir;

        #[test]
        fn scratch_directories_are_owner_only() {
            let scratch = ScratchDir::create().expect("scratch dir");
            let mode = std::fs::metadata(scratch.path()).expect("metadata").permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }
}
