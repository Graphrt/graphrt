//! The yank check at the start of `graphrt run` and `graphrt serve`.
//!
//! `plugin install` and `plugin search` apply the marketplace head they fetch to the plugins that are installed. A
//! person who installs a plugin once and then only runs workflows would never get a yank, so the runtime checks too,
//! before it loads plugins, and never depends on the network to do so:
//!
//! 1. The last head that verified is kept (`~/.graphrt/plugin-marketplace-head.json`). At start it is verified again
//!    (signature, not expired, `seq` not older than the highest seen) and applied to the installed plugins, offline.
//! 2. When the last request for a head was 6 hours ago or more, one more is made in a background thread that waits
//!    two seconds at most. Loading plugins does not wait for it, and a failure (no network, an error answer, an
//!    expired head) means going on with the cache and the state as they are. What it finds is applied when it comes
//!    and counts from the next time plugins are loaded.
//!
//! It only runs when something is installed in `~/.graphrt/plugins`, so a machine without plugins makes no request.
//! Off with `GRAPHRT_PLUGIN_YANK_CHECK=off`, or any setting that turns the marketplace off (`GRAPHRT_MARKETPLACE=off`, `GRAPHRT_PLUGIN_INDEX`), and with `--no-default-plugins`.
//! Builds without the `plugin-yank` feature (the slim ones) do not have it.

use crate::extensions::PluginOptions;
use crate::plugin_catalog::index::printable;
use crate::plugin_catalog::marketplace::{
    CatalogChoice, Marketplace, OpenError, START_LIMITS, apply_head, begin_refresh, cached_head, choose,
    default_skill_roots,
};
use crate::plugin_catalog::{TrustOptions, trust_keys};

/// Environment variable that turns the check at start off (`off`, `none`, `0` or `false`).
pub const YANK_CHECK_ENV: &str = "GRAPHRT_PLUGIN_YANK_CHECK";

/// Whether the check is on for these options.
pub fn enabled(options: &PluginOptions) -> bool {
    enabled_with(options, std::env::var(YANK_CHECK_ENV).ok().as_deref())
}

fn enabled_with(options: &PluginOptions, variable: Option<&str>) -> bool {
    let off = variable
        .is_some_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "off" | "none" | "0" | "false"));
    !options.no_default && !off
}

/// What a check needs: where the plugins are, which marketplace, and the keys its head is verified with.
#[derive(Clone)]
struct Setup {
    install_dir: std::path::PathBuf,
    /// The skill stores to check: the default one, and the one `--skills-dir` names.
    skill_roots: Vec<std::path::PathBuf>,
    base_url: String,
    keys: graphrt_plugin::catalog_signature::CatalogKeys,
}

/// `None` when there is nothing to check (off, no plugins installed, no marketplace, no usable keys).
fn setup(options: &PluginOptions, skills_dir: Option<&std::path::Path>) -> Option<Setup> {
    if !enabled(options) {
        return None;
    }
    let install_dir = graphrt_plugin::default_install_dir()?;
    let mut skill_roots = default_skill_roots();
    skill_roots.extend(skills_dir.map(std::path::Path::to_path_buf).filter(|dir| !skill_roots.contains(dir)));
    if !has_plugins(&install_dir) && !skill_roots.iter().any(|root| root.join("index.json").is_file()) {
        return None;
    }
    let CatalogChoice::Marketplace { base_url, .. } = choose(None, None) else { return None };
    match trust_keys(&base_url, TrustOptions::default()) {
        Ok(keys) => Some(Setup { install_dir, skill_roots, base_url, keys }),
        Err(error) => {
            eprintln!("warning: the plugin yank check is off: {error}");
            None
        }
    }
}

/// Asks the marketplace for a head when that is due (see [`begin_refresh`]) and applies it. Waits for the network, 2
/// seconds at most.
fn refresh_if_due(setup: &Setup) {
    static LAST_REQUEST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    if !network_allowed(&LAST_REQUEST, std::time::Instant::now()) || !begin_refresh(&setup.base_url, &setup.keys) {
        return;
    }
    match Marketplace::open_with(&setup.base_url, setup.keys.clone(), START_LIMITS) {
        Ok(marketplace) => apply_head(marketplace.head(), &setup.install_dir, &setup.skill_roots),
        // No network, an error answer, an expired head: go on with what there is.
        Err(OpenError::Unavailable(_)) => {}
        // A head that does not verify or goes back is worth saying, and changes nothing.
        Err(OpenError::Refused(error)) => {
            eprintln!("warning: the plugin yank check was refused: {}", printable(&error.to_string()));
        }
    }
}

fn apply_cached(setup: &Setup) {
    if let Some(head) = cached_head(&setup.base_url, &setup.keys) {
        apply_head(&head, &setup.install_dir, &setup.skill_roots);
    }
}

/// Applies the cached head now. With `refresh`, asks for a new one in a background thread when it is due (a command that
/// runs for a short time; `serve` has [`watch`]). Says what it did on stderr.
pub fn check_at_start(options: &PluginOptions, skills_dir: Option<&std::path::Path>, refresh: bool) {
    let Some(setup) = setup(options, skills_dir) else { return };
    apply_cached(&setup);
    if !refresh {
        return;
    }
    let spawned =
        std::thread::Builder::new().name("graphrt-plugin-yank-check".to_owned()).spawn(move || refresh_if_due(&setup));
    if let Err(error) = spawned {
        eprintln!("warning: cannot start the plugin yank check: {error}");
    }
}

/// How often `serve` checks again: every 6 hours. `GRAPHRT_PLUGIN_YANK_CHECK_EVERY` (seconds, at least 1) makes the
/// offline check of the cached head more frequent, never less (6 hours at most). A request to the marketplace is
/// spaced apart on top of that (see [`NETWORK_FLOOR`] and `begin_refresh`).
const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);
/// See [`CHECK_EVERY`].
pub const CHECK_EVERY_ENV: &str = "GRAPHRT_PLUGIN_YANK_CHECK_EVERY";
/// This process asks the marketplace for a head no more often than this, whatever the interval and the cache say.
const NETWORK_FLOOR: std::time::Duration = std::time::Duration::from_secs(5 * 60);

fn check_every(variable: Option<&str>) -> std::time::Duration {
    variable
        .and_then(|text| text.trim().parse::<u64>().ok())
        .map_or(CHECK_EVERY, |seconds| std::time::Duration::from_secs(seconds.max(1)).min(CHECK_EVERY))
}

/// Whether this process may ask the marketplace now (the last time was at least [`NETWORK_FLOOR`] ago), and notes that it
/// does. In memory: a file is something a plugin that has run can write.
fn network_allowed(last: &std::sync::Mutex<Option<std::time::Instant>>, now: std::time::Instant) -> bool {
    let mut last = last.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if last.is_some_and(|before| now.saturating_duration_since(before) < NETWORK_FLOOR) {
        return false;
    }
    *last = Some(now);
    true
}

/// For `graphrt serve`: checks the installed plugins now and every 6 hours while the process lives, and disables a
/// plugin that is running and turns out to be yanked as malware: its process is stopped, a request in flight to it fails
/// with the reason, and so does every later one. Needs a Tokio runtime. Says what it did on stderr.
pub fn watch(
    options: &PluginOptions,
    skills_dir: Option<&std::path::Path>,
    plugins: Vec<crate::extensions::WatchedPlugin>,
) {
    let Some(setup) = setup(options, skills_dir) else { return };
    let watched: Vec<_> =
        plugins.into_iter().filter(|plugin| plugin.dir.parent() == Some(setup.install_dir.as_path())).collect();
    let every = check_every(std::env::var(CHECK_EVERY_ENV).ok().as_deref());
    graphrt_core::task::spawn(async move {
        // What was said already about a plugin that cannot be stopped while serving.
        let mut said: std::collections::HashSet<String> = std::collections::HashSet::new();
        loop {
            let for_check = setup.clone();
            let _checked = graphrt_core::task::spawn_blocking(move || {
                apply_cached(&for_check);
                refresh_if_due(&for_check);
            })
            .await;
            let disabled: Vec<_> = watched
                .iter()
                .filter_map(|plugin| disabled_reason(&setup.install_dir, &plugin.dir).map(|reason| (plugin, reason)))
                .collect();
            // Together: a plugin that is slow to stop must not hold the others up.
            let outcomes = futures::future::join_all(
                disabled
                    .iter()
                    .map(|(plugin, reason)| async move { plugin.revoker.revoke(&plugin.name, reason).await }),
            )
            .await;
            for ((plugin, reason), revoked) in disabled.iter().zip(outcomes) {
                if revoked {
                    eprintln!(
                        "WARNING: plugin `{}` was disabled while serving ({}). Its process was stopped, and requests to it fail with that reason.",
                        printable(&plugin.name),
                        printable(reason)
                    );
                } else if !plugin.revoker.knows(&plugin.name) && said.insert(plugin.name.clone()) {
                    eprintln!(
                        "WARNING: plugin `{}` is disabled ({}) but runs inside this server (a WebAssembly module or an MCP preset): it cannot be stopped now and is not loaded again at the next start.",
                        printable(&plugin.name),
                        printable(reason)
                    );
                }
            }
            tokio::time::sleep(every).await;
        }
    });
}

/// Why the plugin in `dir` (a folder of `install_dir`) is disabled now, `None` when it is not. Its folder may have
/// been moved to quarantine: what graphrt recorded says so.
fn disabled_reason(install_dir: &std::path::Path, dir: &std::path::Path) -> Option<String> {
    use graphrt_plugin::Stored;
    let folder = dir.file_name()?.to_str()?;
    if let Some(state) = graphrt_plugin::PluginState::beside(install_dir) {
        match state.read(folder) {
            Stored::Record(record) => {
                if let Some(marker) = record.disabled {
                    return Some(marker.explain());
                }
            }
            Stored::Unreadable(why) => return Some(format!("its state file cannot be read ({why})")),
            Stored::Missing => {}
        }
    }
    dir.join(graphrt_plugin::DISABLED_MARKER)
        .symlink_metadata()
        .is_ok()
        .then(|| format!("it has a `{}` file", graphrt_plugin::DISABLED_MARKER))
}

/// Something is installed (or waits in quarantine for a yank to be lifted).
fn has_plugins(install_dir: &std::path::Path) -> bool {
    let folders = std::fs::read_dir(install_dir).into_iter().flatten().filter_map(Result::ok).any(|entry| {
        let name = entry.file_name();
        !name.to_string_lossy().starts_with('.') && entry.path().is_dir()
    });
    folders || graphrt_plugin::PluginState::beside(install_dir).is_some_and(|state| !state.folders().is_empty())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn the_network_is_asked_at_most_every_five_minutes_by_one_process() {
        let last = std::sync::Mutex::new(None);
        let start = std::time::Instant::now();
        assert!(network_allowed(&last, start));
        assert!(!network_allowed(&last, start + std::time::Duration::from_secs(1)));
        assert!(!network_allowed(&last, start + NETWORK_FLOOR - std::time::Duration::from_secs(1)));
        assert!(network_allowed(&last, start + NETWORK_FLOOR));
    }

    #[test]
    fn the_interval_is_six_hours_unless_the_variable_lowers_it_to_seconds() {
        assert_eq!(check_every(None), CHECK_EVERY);
        assert_eq!(check_every(Some("garbage")), CHECK_EVERY);
        // Never longer than 6 hours: a larger value cannot switch the check off.
        assert_eq!(check_every(Some("86400000")), CHECK_EVERY);
        assert_eq!(check_every(Some("18446744073709551615")), CHECK_EVERY);
        assert_eq!(check_every(Some(" 30 ")), std::time::Duration::from_secs(30));
        assert_eq!(check_every(Some("0")), std::time::Duration::from_secs(1));
    }

    #[test]
    fn the_check_is_off_with_no_default_plugins_the_project_setting_or_the_variable() {
        let on = PluginOptions::default();
        let no_default = PluginOptions { no_default: true, ..PluginOptions::default() };
        assert!(!enabled_with(&on, Some("off")) && !enabled_with(&no_default, None));
        assert!(enabled_with(&on, None));
        // These values of the variable, and no others, turn it off.
        for value in ["off", "OFF", " none ", "0", "false"] {
            assert!(!enabled_with(&on, Some(value)), "{value}");
        }
        for value in ["on", "1", "", "yes"] {
            assert!(enabled_with(&on, Some(value)), "{value}");
        }
    }
}
