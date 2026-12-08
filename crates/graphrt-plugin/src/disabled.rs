//! Disabling an installed plugin that the marketplace yanked as malware, and enabling it again when the yank is lifted.
//!
//! The rule (G8 of the auto-yank plan): the installed version of a plugin is yanked as malware in a head that verified
//! (so the class was read by [`crate::marketplace::VerifiedHead::yank`]). Then the plugin is disabled in graphrt's own
//! state (see [`crate::state`]: outside the plugin's folder, which the plugin can write), and [`crate::discover`]
//! stops finding it. As a second layer its folder is moved to the quarantine directory when that can be done; a
//! failed move does not undo the disabling. When a later verified head no longer yanks that version, a disabled state
//! that a rule made is removed and the folder is moved back. One that a person made is never written, changed or
//! removed here, and neither is one that cannot be read.
//!
//! Which version is installed is what graphrt recorded when it installed it. A plugin installed before that record
//! existed is identified by its manifest the first time it is seen (best effort: a plugin that rewrote its own manifest
//! before that is not recognised), and recorded as it was then. A plugin installed from a folder or a git checkout is
//! not one the marketplace can yank.

use std::collections::BTreeSet;
use std::path::Path;

use crate::discover::{DisabledMarker, MarkerSource};
use crate::manifest::{PluginManifest, is_valid_name, manifest_in};
use crate::marketplace::{ReleaseKind, VerifiedHead, YankClass};
use crate::state::{InstallRecord, InstallSource, PluginRecord, PluginState, Stored};

/// What [`reconcile_installed`] did, as `name@version` (and why, for a failure).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reconciled {
    /// Plugins that were disabled now.
    pub disabled: Vec<String>,
    /// Plugins that were disabled by a rule before and are enabled again.
    pub recovered: Vec<String>,
    /// Plugins that are yanked as malware and that a person had disabled already: left as they are.
    pub user_disabled: Vec<String>,
    /// Plugins whose manifest names another version than the one graphrt installed (the record decides).
    pub mismatched: Vec<String>,
    /// A plugin that could not be disabled or enabled, or a quarantine that did not work.
    pub errors: Vec<String>,
}

/// Applies a verified head to the plugins installed under `install_dir` (each in its own folder).
pub fn reconcile_installed(install_dir: &Path, head: &VerifiedHead, now_unix: i64) -> Reconciled {
    let mut done = Reconciled::default();
    let Some(state) = PluginState::beside(install_dir) else { return done };
    let mut folders: BTreeSet<String> = state.folders().into_iter().collect();
    if let Ok(entries) = std::fs::read_dir(install_dir) {
        folders.extend(
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.path().is_dir())
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| is_valid_name(name)),
        );
    }
    for folder in folders {
        reconcile_one(install_dir, &state, &folder, head, now_unix, &mut done);
    }
    done
}

fn reconcile_one(
    install_dir: &Path,
    state: &PluginState,
    folder: &str,
    head: &VerifiedHead,
    now_unix: i64,
    done: &mut Reconciled,
) {
    let dir = install_dir.join(folder);
    let mut record = match state.read(folder) {
        Stored::Record(record) => *record,
        Stored::Missing => PluginRecord::default(),
        // It disables the plugin (see `discover`) and is not ours to overwrite.
        Stored::Unreadable(why) => {
            done.errors.push(format!("{folder}: its state file cannot be read ({why}); it stays disabled"));
            return;
        }
    };
    let mut changed = false;
    // The identity of the installed version: the record of the install, not the manifest in the folder.
    if record.install.is_none() {
        let manifest = manifest_in(&dir).and_then(|path| PluginManifest::from_file(&path).ok());
        let Some(manifest) = manifest else { return };
        record.install = Some(InstallRecord {
            name: manifest.name,
            version: manifest.version,
            sha256: None,
            source: InstallSource::Unrecorded,
            origin: None,
            time: format_utc_seconds(now_unix),
        });
        changed = true;
    }
    let Some(install) = record.install.clone() else { return };
    let manifest = manifest_in(&dir).and_then(|path| PluginManifest::from_file(&path).ok());
    // Two identities, and a match on either is a hit: what graphrt recorded, and what the manifest says now. A plugin that
    // has run can rewrite its own state file (to say `local`, or another version) as easily as its manifest, so it
    // has to change both to get away, and a plugin that is not what the record says is reported.
    let mut identities: Vec<(String, String)> = Vec::new();
    if install.can_be_yanked() {
        identities.push((install.name.clone(), install.version.clone()));
    }
    if let Some(manifest) = &manifest {
        let seen = (manifest.name.clone(), manifest.version.clone());
        if !identities.contains(&seen) {
            if (manifest.name != install.name || manifest.version != install.version) && install.can_be_yanked() {
                done.mismatched
                    .push(format!("{}@{} (its manifest says {}@{})", install.name, install.version, seen.0, seen.1));
            }
            identities.push(seen);
        }
    }
    let hit = identities.iter().find(|(name, version)| {
        head.yank(ReleaseKind::Plugin, name, version).is_some_and(|yank| yank.class == YankClass::Malware)
    });
    let malware = hit.is_some();
    // The identity to speak of: the one that was yanked, else the recorded one.
    let (name, version) = hit.cloned().unwrap_or_else(|| (install.name.clone(), install.version.clone()));
    let label = format!("{name}@{version}");
    let says_something = identities
        .iter()
        .chain([&(install.name.clone(), install.version.clone())])
        .any(|(name, _)| head.head.entry(ReleaseKind::Plugin, name).is_some());
    if malware {
        match &record.disabled {
            Some(marker) if marker.source == MarkerSource::User => {
                done.user_disabled.push(label);
                return;
            }
            Some(marker) if marker.version == version && marker.class == "malware" => {
                // Already disabled. A folder that could not be moved before may be movable now.
                if marker.quarantined_to.is_none() && dir.is_dir() {
                    let mut marker = marker.clone();
                    if quarantine_into(state, &dir, &name, &version, now_unix, &mut marker, done) {
                        record.disabled = Some(marker);
                        write(state, folder, &record, &label, done);
                    }
                } else if changed {
                    write(state, folder, &record, &label, done);
                }
                return;
            }
            _ => {}
        }
        let mut marker = DisabledMarker {
            class: "malware".to_owned(),
            source: MarkerSource::Auto,
            version: version.clone(),
            head_seq: head.head.seq,
            time: format_utc_seconds(now_unix),
            quarantined_to: None,
        };
        // The state first: it is what disables the plugin. The move is the second layer, whatever the first did.
        record.disabled = Some(marker.clone());
        let recorded = state.write(folder, &record);
        let moved = dir.is_dir() && quarantine_into(state, &dir, &name, &version, now_unix, &mut marker, done);
        match recorded {
            Ok(()) => {
                if moved {
                    record.disabled = Some(marker);
                    write(state, folder, &record, &label, done);
                }
                done.disabled.push(label);
            }
            Err(error) if moved => {
                done.errors.push(format!("{label}: cannot record that it is disabled: {error}"));
                done.disabled.push(label);
            }
            Err(error) => done.errors.push(format!("{label}: cannot disable it: {error}")),
        }
        return;
    }
    // Not yanked as malware by this head. A disabled state that a rule made is lifted, but only by a head that says
    // something about this plugin (its name is there) and that is not older than the one that disabled it.
    let Some(marker) = record.disabled.clone() else {
        if changed {
            write(state, folder, &record, &label, done);
        }
        return;
    };
    if marker.source != MarkerSource::Auto || !says_something || head.head.seq < marker.head_seq {
        return;
    }
    if let Some(quarantined) = &marker.quarantined_to
        && let Err(error) = state.restore(Path::new(quarantined), &dir)
    {
        done.errors.push(format!("{label}: cannot move it back from {quarantined}: {error}; it stays disabled"));
        return;
    }
    record.disabled = None;
    match state.write(folder, &record) {
        Ok(()) => done.recovered.push(label),
        Err(error) => done.errors.push(format!("{label}: cannot enable it: {error}")),
    }
}

/// Moves the folder to the quarantine directory and says where in `marker`. `false` (and a note) when it cannot.
fn quarantine_into(
    state: &PluginState,
    dir: &Path,
    name: &str,
    version: &str,
    now_unix: i64,
    marker: &mut DisabledMarker,
    done: &mut Reconciled,
) -> bool {
    match state.quarantine(dir, name, version, now_unix) {
        Ok(target) => {
            marker.quarantined_to = Some(target.display().to_string());
            true
        }
        Err(error) => {
            done.errors
                .push(format!("{name}@{version}: not moved to quarantine ({error}); it is disabled all the same"));
            false
        }
    }
}

fn write(state: &PluginState, folder: &str, record: &PluginRecord, label: &str, done: &mut Reconciled) {
    if let Err(error) = state.write(folder, record) {
        done.errors.push(format!("{label}: cannot write its state: {error}"));
    }
}

/// `YYYY-MM-DDTHH:MM:SSZ` for seconds since the Unix epoch (UTC).
pub fn format_utc_seconds(seconds: i64) -> String {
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
