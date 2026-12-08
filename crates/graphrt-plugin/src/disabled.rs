//! Disabling an installed plugin that the marketplace yanked as malware, and enabling it again when the yank is lifted.
//!
//! The rule (G8 of the auto-yank plan): the installed version of a plugin is yanked as malware in a head that verified
//! (so the class was read by [`crate::marketplace::VerifiedHead::yank`]), then the plugin directory gets a
//! [`DISABLED_MARKER`] with `source: auto` and [`crate::discover`] stops finding it. When a later verified head no longer
//! yanks that version as malware, the marker that a rule made is removed. A marker that a person made is never written,
//! changed or removed here, and neither is one that cannot be read.

use std::path::Path;

use crate::discover::{DISABLED_MARKER, DisabledMarker, MarkerSource};
use crate::manifest::{PluginManifest, manifest_in};
use crate::marketplace::{ReleaseKind, VerifiedHead, YankClass};

/// What [`reconcile_installed`] did, as `name@version` (and why, for a failure).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reconciled {
    /// Plugins that were disabled now.
    pub disabled: Vec<String>,
    /// Plugins that were disabled by a rule before and are enabled again.
    pub recovered: Vec<String>,
    /// Plugins that are yanked as malware and that a person had disabled already: left as they are.
    pub user_disabled: Vec<String>,
    /// A plugin that could not be disabled or enabled (a marker that cannot be written or removed).
    pub errors: Vec<String>,
}

/// Applies a verified head to the plugins installed under `install_dir` (each in its own folder).
pub fn reconcile_installed(install_dir: &Path, head: &VerifiedHead, now_unix: i64) -> Reconciled {
    let mut done = Reconciled::default();
    let Ok(entries) = std::fs::read_dir(install_dir) else { return done };
    let mut dirs: Vec<_> =
        entries.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| path.is_dir()).collect();
    dirs.sort_unstable();
    for dir in dirs {
        let Some(manifest) = manifest_in(&dir) else { continue };
        let Ok(plugin) = PluginManifest::from_file(&manifest) else { continue };
        let (name, version) = (plugin.name.clone(), plugin.version.clone());
        let label = format!("{name}@{version}");
        let marker = DisabledMarker::read(&dir);
        let malware =
            head.yank(ReleaseKind::Plugin, &name, &version).is_some_and(|yank| yank.class == YankClass::Malware);
        if malware {
            match marker {
                Some(marker) if marker.source == MarkerSource::User => done.user_disabled.push(label),
                Some(marker) if marker.version == version && marker.class == "malware" => {}
                _ => {
                    let new = DisabledMarker {
                        class: "malware".to_owned(),
                        source: MarkerSource::Auto,
                        version,
                        head_seq: head.head.seq,
                        time: format_utc_seconds(now_unix),
                    };
                    match write_marker(&dir, &new) {
                        Ok(()) => done.disabled.push(label),
                        Err(error) => done.errors.push(format!("{label}: cannot disable it: {error}")),
                    }
                }
            }
            continue;
        }
        // Not yanked as malware by this head. A marker that a rule made is lifted, but only by a head that says
        // something about this plugin (its name is there) and that is not older than the one that disabled it.
        let Some(marker) = marker else { continue };
        let says_something = head.head.entry(ReleaseKind::Plugin, &name).is_some();
        if marker.source == MarkerSource::Auto && says_something && head.head.seq >= marker.head_seq {
            match std::fs::remove_file(dir.join(DISABLED_MARKER)) {
                Ok(()) => done.recovered.push(label),
                Err(error) => done.errors.push(format!("{label}: cannot enable it: {error}")),
            }
        }
    }
    done
}

/// Writes the marker next to the manifest, whole or not at all.
fn write_marker(dir: &Path, marker: &DisabledMarker) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(marker).map_err(std::io::Error::other)?;
    let temporary = dir.join(format!("{DISABLED_MARKER}.tmp"));
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(&temporary, dir.join(DISABLED_MARKER)).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}

/// `YYYY-MM-DDTHH:MM:SSZ` for seconds since the Unix epoch (UTC).
fn format_utc_seconds(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    // Civil from days (Howard Hinnant's algorithm).
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", of_day / 3_600, of_day % 3_600 / 60, of_day % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::marketplace::parse_utc_seconds;

    #[test]
    fn a_time_is_written_so_that_it_reads_back() {
        for text in ["1970-01-01T00:00:00Z", "2026-12-08T12:34:56Z", "2024-02-29T23:59:59Z", "2000-03-01T00:00:00Z"] {
            assert_eq!(format_utc_seconds(parse_utc_seconds(text).unwrap()), text);
        }
    }
}
