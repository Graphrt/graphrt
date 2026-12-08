//! The permissions of an installed plugin that a person approved, and the check of an install against them.
//!
//! `graphrt plugin install` of a version that asks for more than the installed one was approved for stops, shows what
//! is added, and goes ahead with `--approve-permissions` (graphrt has no interactive prompt). The rules and the store
//! are in [`graphrt_plugin::approval`]. Builds without the `plugin-sandbox` feature (the slim ones) do not know the
//! permission keys and have nothing to compare.

use std::path::Path;

use graphrt_plugin::{LoadedManifest, PluginError};

/// The check to run on the manifest of a plugin before it replaces the installed copy in `root`.
#[cfg(all(feature = "plugin-sandbox", feature = "plugin-yank"))]
pub fn reviewer<'a>(root: &'a Path, approve: bool) -> impl Fn(&LoadedManifest) -> Result<(), PluginError> + 'a {
    move |new| {
        use graphrt_plugin::approval::{Review, review, widened_message};
        let Some(state) = graphrt_plugin::PluginState::beside(root) else { return Ok(()) };
        let name = &new.manifest.name;
        // What was approved; for a plugin from before approvals, what is installed there now.
        let (approved, from) = match state.approved(name) {
            Some(approved) => (Some(approved.permissions), Some(approved.version)),
            None => match LoadedManifest::from_dir(&root.join(name)) {
                Ok(installed) => (Some(installed.manifest.permissions), Some(installed.manifest.version)),
                Err(_) => (None, None),
            },
        };
        let to = &new.manifest.version;
        match review(approved.as_ref(), &new.manifest.permissions) {
            Review::First(lines) => {
                let lines: Vec<String> =
                    lines.iter().map(|l| format!("  {}", crate::plugin_catalog::index::printable(l))).collect();
                if !lines.is_empty() {
                    eprintln!("`{name}` {to} asks for these permissions:\n{}", lines.join("\n"));
                }
                Ok(())
            }
            Review::Within(difference) => {
                if !difference.is_empty() {
                    eprintln!("`{name}` {to} asks for less than before:");
                    for line in difference.lines() {
                        eprintln!("  {}", crate::plugin_catalog::index::printable(&line));
                    }
                }
                Ok(())
            }
            Review::Widened(difference) => {
                // The grants quote the manifest: each is made printable before it is shown.
                let difference = graphrt_plugin::approval::PermissionDiff {
                    added: difference.added.iter().map(|g| crate::plugin_catalog::index::printable(g)).collect(),
                    removed: difference.removed.iter().map(|g| crate::plugin_catalog::index::printable(g)).collect(),
                };
                let message = widened_message(
                    &crate::plugin_catalog::index::printable(name),
                    from.map(|v| crate::plugin_catalog::index::printable(&v)).as_deref(),
                    &crate::plugin_catalog::index::printable(to),
                    &difference,
                );
                if approve {
                    eprintln!("{message}\n(approved with --approve-permissions)");
                    Ok(())
                } else {
                    Err(PluginError::Install(message))
                }
            }
        }
    }
}

#[cfg(not(all(feature = "plugin-sandbox", feature = "plugin-yank")))]
pub fn reviewer<'a>(_root: &'a Path, _approve: bool) -> impl Fn(&LoadedManifest) -> Result<(), PluginError> + 'a {
    |_| Ok(())
}

/// Record the permissions of the plugin that was just installed as the approved ones. A failure is a warning: the
/// plugin is installed, and its folder is what the next update is compared to.
pub fn record(root: &Path, installed: &LoadedManifest) {
    #[cfg(all(feature = "plugin-sandbox", feature = "plugin-yank"))]
    if let Some(state) = graphrt_plugin::PluginState::beside(root) {
        let approved = graphrt_plugin::approval::ApprovedPermissions {
            version: installed.manifest.version.clone(),
            time: graphrt_plugin::format_utc_seconds(graphrt_plugin::marketplace::now_unix_seconds()),
            permissions: installed.manifest.permissions.clone(),
        };
        if let Err(error) = state.record_approval(&installed.manifest.name, approved) {
            eprintln!(
                "warning: cannot record the permissions of {} in {}: {error}",
                installed.manifest.name,
                state.dir().display()
            );
        }
    }
    #[cfg(not(all(feature = "plugin-sandbox", feature = "plugin-yank")))]
    let _ = (root, installed);
}

/// Forget what was approved for `name` (it was removed).
pub fn forget(root: &Path, name: &str) {
    #[cfg(all(feature = "plugin-sandbox", feature = "plugin-yank"))]
    if let Some(state) = graphrt_plugin::PluginState::beside(root)
        && let Err(error) = state.forget_approval(name)
    {
        eprintln!("warning: cannot forget the approved permissions of {name}: {error}");
    }
    #[cfg(not(all(feature = "plugin-sandbox", feature = "plugin-yank")))]
    let _ = (root, name);
}
