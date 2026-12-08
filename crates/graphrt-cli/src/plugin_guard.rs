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
//! Off with `GRAPHRT_PLUGIN_YANK_CHECK=off`, `plugin_yank_check: false` in the project config, or any setting that
//! turns the marketplace off (`GRAPHRT_MARKETPLACE=off`, `GRAPHRT_PLUGIN_INDEX`), and with `--no-default-plugins`.
//! Builds without the `plugin-yank` feature (the slim ones) do not have it.

use crate::extensions::PluginOptions;
use crate::plugin_catalog::index::printable;
use crate::plugin_catalog::marketplace::{
    CatalogChoice, Marketplace, OpenError, START_LIMITS, begin_refresh, check_cached, choose, print_reconciled,
};
use crate::plugin_catalog::{TrustOptions, trust_keys};

/// Environment variable that turns the check at start off (`off`, `none`, `0` or `false`).
pub const YANK_CHECK_ENV: &str = "GRAPHRT_PLUGIN_YANK_CHECK";

static TURNED_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Turns the check off for this process (`plugin_yank_check: false` of the project config).
pub fn turn_off() {
    TURNED_OFF.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether the check is on for these options.
pub fn enabled(options: &PluginOptions) -> bool {
    enabled_with(
        options,
        TURNED_OFF.load(std::sync::atomic::Ordering::Relaxed),
        std::env::var(YANK_CHECK_ENV).ok().as_deref(),
    )
}

fn enabled_with(options: &PluginOptions, turned_off: bool, variable: Option<&str>) -> bool {
    let off = variable
        .is_some_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "off" | "none" | "0" | "false"));
    !options.no_default && !turned_off && !off
}

/// Applies the cached head now, and asks for a new one in the background when it is due. Says what it did on stderr.
pub fn check_at_start(options: &PluginOptions) {
    if !enabled(options) {
        return;
    }
    let Some(install_dir) = graphrt_plugin::default_install_dir() else { return };
    if !has_plugins(&install_dir) {
        return;
    }
    let CatalogChoice::Marketplace { base_url, .. } = choose(None, None) else { return };
    let keys = match trust_keys(&base_url, TrustOptions::default()) {
        Ok(keys) => keys,
        Err(error) => {
            eprintln!("warning: the plugin yank check is off: {error}");
            return;
        }
    };
    if let Some(done) = check_cached(&base_url, &keys, &install_dir) {
        print_reconciled(&done);
    }
    if !begin_refresh(&base_url) {
        return;
    }
    let spawned = std::thread::Builder::new().name("graphrt-plugin-yank-check".to_owned()).spawn(move || {
        match Marketplace::open_with(&base_url, keys, START_LIMITS) {
            Ok(marketplace) => marketplace.apply_to_installed(&install_dir),
            // No network, an error answer, an expired head: go on with what there is.
            Err(OpenError::Unavailable(_)) => {}
            // A head that does not verify or goes back is worth saying, and changes nothing.
            Err(OpenError::Refused(error)) => {
                eprintln!("warning: the plugin yank check was refused: {}", printable(&error.to_string()));
            }
        }
    });
    if let Err(error) = spawned {
        eprintln!("warning: cannot start the plugin yank check: {error}");
    }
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
    fn the_check_is_off_with_no_default_plugins_the_project_setting_or_the_variable() {
        let on = PluginOptions::default();
        let no_default = PluginOptions { no_default: true, ..PluginOptions::default() };
        assert!(!enabled_with(&on, true, None) && !enabled_with(&no_default, false, None));
        assert!(enabled_with(&on, false, None));
        // These values of the variable, and no others, turn it off.
        for value in ["off", "OFF", " none ", "0", "false"] {
            assert!(!enabled_with(&on, false, Some(value)), "{value}");
        }
        for value in ["on", "1", "", "yes"] {
            assert!(enabled_with(&on, false, Some(value)), "{value}");
        }
    }
}
