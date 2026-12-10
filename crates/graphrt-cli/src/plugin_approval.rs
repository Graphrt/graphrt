//! The permissions of an installed plugin that a person approved, and the check of an install against them.
//!
//! `graphrt plugin install` of a version that asks for more than the installed one was approved for stops, shows what
//! is added, and goes ahead with `--approve-permissions` (graphrt has no interactive prompt), or with
//! `--approve-permissions="<line>"` for each line added. A plugin folder that changed after its install and asks for
//! more is not loaded (see `graphrt_plugin::discover`) until `graphrt plugin approve`. The rules and the store are in
//! [`graphrt_plugin::approval`]. Builds without the `plugin-sandbox` feature (the slim ones) do not know the
//! permission keys and have nothing to compare.

use std::path::Path;

use graphrt_plugin::{LoadedManifest, PluginError};

/// The check to run on the manifest of a plugin before it replaces the installed copy in `root`.
#[cfg(all(feature = "plugin-sandbox", feature = "plugin-yank"))]
pub fn reviewer<'a>(root: &'a Path, consent: &'a Consent) -> impl Fn(&LoadedManifest) -> Result<(), PluginError> + 'a {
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
                let missing = consent.missing(&difference);
                if missing.is_empty() {
                    eprintln!("{message}\n(approved with --approve-permissions)");
                    Ok(())
                } else if matches!(consent, Consent::Only(_)) {
                    Err(PluginError::Install(format!(
                        "{message}\n--approve-permissions does not name {}: nothing is installed",
                        missing.join(", ")
                    )))
                } else {
                    Err(PluginError::Install(message))
                }
            }
        }
    }
}

#[cfg(not(all(feature = "plugin-sandbox", feature = "plugin-yank")))]
pub fn reviewer<'a>(
    _root: &'a Path,
    _consent: &'a Consent,
) -> impl Fn(&LoadedManifest) -> Result<(), PluginError> + 'a {
    |_| Ok(())
}

/// What `--approve-permissions` said.
#[cfg(all(feature = "plugin-sandbox", feature = "plugin-yank"))]
pub use graphrt_plugin::approval::Consent;

/// What `--approve-permissions` said: builds without the sandbox have no permission keys, and builds without
/// `plugin-yank` no record of what was approved, so nothing to compare.
#[cfg(not(all(feature = "plugin-sandbox", feature = "plugin-yank")))]
#[derive(Debug, Clone, Default)]
pub struct Consent;

#[cfg(not(all(feature = "plugin-sandbox", feature = "plugin-yank")))]
impl Consent {
    pub fn from_flag_values(_values: &[String]) -> Self {
        Self
    }
}

/// `graphrt plugin approve NAME [GRANT]...`: record what the folder of an installed plugin asks for now as approved,
/// after showing what it adds. With grants, only when they name every line added.
///
/// @throws CliError - no such plugin, its manifest does not read, or the grants leave a line out.
#[cfg(all(feature = "plugin-sandbox", feature = "plugin-yank"))]
pub fn approve(root: &Path, name: &str, grants: &[String]) -> Result<u8, crate::error::CliError> {
    use crate::error::CliError;
    use crate::plugin_catalog::index::printable;
    use graphrt_plugin::approval::{diff, grants as grant_lines};

    if !graphrt_plugin::is_valid_name(name) {
        return Err(CliError::usage(format!("`{name}` is not a valid plugin name")));
    }
    let installed = LoadedManifest::from_dir(&root.join(name))
        .map_err(|e| CliError::usage(format!("no installed plugin `{name}` in {}: {e}", root.display())))?;
    let state = graphrt_plugin::PluginState::beside(root)
        .ok_or_else(|| CliError::failed(format!("{} has no state directory next to it", root.display())))?;
    let consent = if grants.is_empty() { Consent::Everything } else { Consent::Only(grants.to_vec()) };
    let permissions = &installed.manifest.permissions;
    let added = match state.approved(name) {
        Some(approved) => diff(&approved.permissions, permissions).added,
        None => grant_lines(permissions).into_iter().collect(),
    };
    let difference = graphrt_plugin::approval::PermissionDiff { added, removed: Vec::new() };
    if difference.added.is_empty() {
        return say(&format!("`{name}` asks for nothing beyond what was approved\n"));
    }
    let missing = consent.missing(&difference);
    let shown: Vec<String> = difference.added.iter().map(|g| format!("  + {}", printable(g))).collect();
    if !missing.is_empty() {
        return Err(CliError::failed(format!(
            "`{name}` asks for:\n{}\nthe grants given do not name {}: nothing is approved",
            shown.join("\n"),
            missing.iter().map(|g| printable(g)).collect::<Vec<_>>().join(", ")
        )));
    }
    record(root, &installed);
    say(&format!("approved for `{name}` {}:\n{}\n", printable(&installed.manifest.version), shown.join("\n")))
}

#[cfg(all(feature = "plugin-sandbox", feature = "plugin-yank"))]
fn say(text: &str) -> Result<u8, crate::error::CliError> {
    use std::io::Write as _;
    std::io::stdout().lock().write_all(text.as_bytes()).map_err(|e| crate::error::CliError::failed(e.to_string()))?;
    Ok(crate::error::EXIT_OK)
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
