//! The permissions a person approved for an installed plugin, and what changes when a new version asks for more.
//!
//! A plugin that was fine with `api.acme.com` and a scratch folder can come back in the next version with `exec: true`
//! and `*.evil.example`, and nothing in the install output would say so. graphrt keeps, per plugin and next to the
//! install directory (in the state file, see [`crate::state`], never in the plugin's own folder), what was approved:
//! the permissions of the version that was installed, and when. An install of another version is compared to it:
//!
//! - **same or fewer permissions**: it installs, and the record is replaced by the smaller set;
//! - **more** (a new domain, a wider `exec`, `secrets` where only names were granted, no declaration where there was
//!   one: that runs unconfined): the install stops with the difference, and goes ahead only when the person says so
//!   (`graphrt plugin install --approve-permissions`). graphrt has no interactive prompt, as for `--yes`.
//!
//! A plugin installed before this record existed has no approval: what is installed there now is taken as the one.
//! The first install of a plugin is shown its permissions and recorded: choosing to install it is the approval.
//!
//! The comparison is on the *grants* a manifest makes, one line each (`domain api.acme.com`, `exec git`), and a grant
//! counts as covered only when the approved set has the same line, or a broader one of the same kind: `exec: true`
//! covers every program, `secrets: true` every secret name. Paths and domains are not compared by prefix or by
//! wildcard: a path under an approved folder is one more line to approve, because being asked once too often costs
//! less than missing a widening.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::manifest::{ExecPermission, Permissions};

/// What a person approved for the installed version of a plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovedPermissions {
    /// The version the permissions are those of.
    pub version: String,
    /// When, UTC, `YYYY-MM-DDTHH:MM:SSZ`.
    #[serde(default)]
    pub time: String,
    /// The permissions of that version's manifest.
    pub permissions: Permissions,
}

/// How a manifest's permissions differ from the approved ones.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionDiff {
    /// Grants the new manifest makes that the approved set does not cover.
    pub added: Vec<String>,
    /// Grants the approved set made that the new manifest no longer asks for.
    pub removed: Vec<String>,
}

impl PermissionDiff {
    /// The new version asks for more than was approved.
    pub fn widens(&self) -> bool {
        !self.added.is_empty()
    }

    /// Nothing changed.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }

    /// The difference as lines for a person: `+ domain api.acme.com`, `- exec git`.
    pub fn lines(&self) -> Vec<String> {
        self.added
            .iter()
            .map(|grant| format!("+ {grant}"))
            .chain(self.removed.iter().map(|grant| format!("- {grant}")))
            .collect()
    }
}

/// What approving or refusing an install decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Review {
    /// There is nothing approved to compare with (the first install): these are the grants it makes.
    First(Vec<String>),
    /// Nothing is asked for beyond what was approved (the diff may list what was dropped).
    Within(PermissionDiff),
    /// More than was approved is asked for.
    Widened(PermissionDiff),
}

/// The grants a manifest makes, one line each, sorted. A manifest that declares no sandbox grants `unconfined`: a
/// host in `warn` mode runs it with every access of the user, which is more than any declared set.
pub fn grants(permissions: &Permissions) -> BTreeSet<String> {
    let mut grants = BTreeSet::new();
    if !permissions.declares_sandbox() {
        grants.insert("unconfined (declares no domains, fs or exec: runs with every access of the user)".to_owned());
    }
    if permissions.network {
        grants.insert("network".to_owned());
    }
    if permissions.secrets {
        grants.insert("secrets (every secret in plaintext, for a trusted plugin)".to_owned());
    }
    grants.extend(permissions.secret_names.iter().map(|name| format!("secret {name}")));
    grants.extend(permissions.env.iter().map(|name| format!("env {name}")));
    #[cfg(feature = "files")]
    grants.extend(permissions.files.iter().map(|access| format!("files {access:?}").to_ascii_lowercase()));
    grants.extend(permissions.domains.iter().map(|domain| format!("domain {domain}")));
    if let Some(fs) = &permissions.fs {
        grants.extend(fs.read.iter().map(|path| format!("fs read {path}")));
        grants.extend(fs.write.iter().map(|path| format!("fs write {path}")));
    }
    if permissions.display {
        grants.insert("display (the windows, screen and keys of your session's display server)".to_owned());
    }
    match &permissions.exec {
        Some(ExecPermission::Any(true)) => {
            grants.insert("exec any program".to_owned());
        }
        Some(ExecPermission::Programs(names)) => grants.extend(names.iter().map(|name| format!("exec {name}"))),
        Some(ExecPermission::Any(false)) | None => {}
    }
    grants
}

/// Whether the approved grants cover `grant`.
fn covered(approved: &BTreeSet<String>, grant: &str) -> bool {
    if approved.contains(grant) {
        return true;
    }
    if grant.starts_with("exec ") && approved.contains("exec any program") {
        return true;
    }
    // A write grant covers reading the same folder.
    if let Some(path) = grant.strip_prefix("fs read ") {
        return approved.contains(&format!("fs write {path}"));
    }
    grant.starts_with("secret ") && approved.iter().any(|a| a.starts_with("secrets "))
}

/// How `new` differs from `approved`.
pub fn diff(approved: &Permissions, new: &Permissions) -> PermissionDiff {
    let before = grants(approved);
    let after = grants(new);
    PermissionDiff {
        added: after.iter().filter(|grant| !covered(&before, grant)).cloned().collect(),
        removed: before.iter().filter(|grant| !covered(&after, grant)).cloned().collect(),
    }
}

/// What to do with an install of a plugin whose manifest has `new` when `approved` is what was approved (`None`:
/// nothing was).
pub fn review(approved: Option<&Permissions>, new: &Permissions) -> Review {
    match approved {
        None => Review::First(grants(new).into_iter().collect()),
        Some(approved) => {
            let difference = diff(approved, new);
            if difference.widens() { Review::Widened(difference) } else { Review::Within(difference) }
        }
    }
}

/// What a person said yes to when a plugin asks for more than was approved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Consent {
    /// Nothing: a widening stops.
    #[default]
    None,
    /// Whatever the new version adds (`--approve-permissions` alone).
    Everything,
    /// Only these grants, as the refusal prints them (`--approve-permissions="domain api.acme.com"`). A widening
    /// that adds any other grant still stops, so an approval never covers a line the person did not read.
    Only(Vec<String>),
}

impl Consent {
    /// From the values of `--approve-permissions`: none given is [`Consent::None`], the flag alone (an empty value)
    /// is [`Consent::Everything`], grants are [`Consent::Only`].
    pub fn from_flag_values(values: &[String]) -> Self {
        if values.is_empty() {
            return Self::None;
        }
        let grants: Vec<String> =
            values.iter().map(|v| v.trim()).filter(|v| !v.is_empty()).map(str::to_owned).collect();
        if grants.len() < values.len() { Self::Everything } else { Self::Only(grants) }
    }

    /// The grants of `difference.added` that this consent does not cover, in order. Empty: the widening is approved.
    pub fn missing(&self, difference: &PermissionDiff) -> Vec<String> {
        match self {
            Self::None => difference.added.clone(),
            Self::Everything => Vec::new(),
            Self::Only(grants) => difference.added.iter().filter(|added| !grants.contains(added)).cloned().collect(),
        }
    }
}

/// How the permissions the manifest in a plugin folder asks for now differ from the ones approved for it, when they
/// ask for more: the folder changed after its install (a copy over it, a `git pull` in it, an install by another
/// program, an edit by hand), so what runs is not what was approved. `None` when nothing was approved or nothing is
/// added.
pub fn widened_since_approval(approved: &ApprovedPermissions, current: &Permissions) -> Option<PermissionDiff> {
    let difference = diff(&approved.permissions, current);
    difference.widens().then_some(difference)
}

/// The sentence that says why a plugin whose folder asks for more than was approved is not loaded.
pub fn not_loaded_message(name: &str, approved: &ApprovedPermissions, difference: &PermissionDiff) -> String {
    let mut text = format!(
        "not loaded: its manifest asks for more permissions than were approved for version {} ({}), so the folder \
         changed after its install:",
        approved.version, approved.time
    );
    for line in difference.lines() {
        let _ = write!(text, " {line};");
    }
    let _ = write!(
        text,
        " review them, then `graphrt plugin approve {name}`, or `graphrt plugin install` a version you trust"
    );
    text
}

/// The text of a refusal that lists what the new version asks for, and how to say yes.
pub fn widened_message(name: &str, from: Option<&str>, to: &str, difference: &PermissionDiff) -> String {
    let mut text = match from {
        Some(from) => format!("`{name}` {to} asks for more permissions than {from}, which you approved:\n"),
        None => format!("`{name}` {to} asks for more permissions than what is installed now:\n"),
    };
    for line in difference.lines() {
        let _ = writeln!(text, "  {line}");
    }
    text.push_str(
        "the installed version stays. Review the changes, and if you accept them install again with \
         `--approve-permissions`, or approve each line with ",
    );
    text.push_str(&approve_flags(&difference.added));
    text
}

/// `--approve-permissions="<grant>"` for each grant, the way a shell takes them.
pub fn approve_flags(grants: &[String]) -> String {
    grants.iter().map(|grant| format!("--approve-permissions=\"{grant}\"")).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::FsPermissions;

    fn permissions(domains: &[&str], exec: Option<ExecPermission>) -> Permissions {
        Permissions {
            domains: domains.iter().map(|d| (*d).to_owned()).collect(),
            exec,
            fs: Some(FsPermissions::default()),
            ..Permissions::default()
        }
    }

    #[test]
    fn the_same_permissions_change_nothing() {
        let p = permissions(&["api.acme.com"], Some(ExecPermission::Any(false)));
        assert!(diff(&p, &p).is_empty());
        assert!(matches!(review(Some(&p), &p), Review::Within(d) if d.is_empty()));
    }

    #[test]
    fn a_new_domain_widens_and_a_dropped_one_does_not() {
        let old = permissions(&["api.acme.com", "cdn.acme.com"], Some(ExecPermission::Any(false)));
        let new = permissions(&["api.acme.com", "evil.example"], Some(ExecPermission::Any(false)));
        let difference = diff(&old, &new);
        assert_eq!(difference.added, ["domain evil.example"]);
        assert_eq!(difference.removed, ["domain cdn.acme.com"]);
        assert!(matches!(review(Some(&old), &new), Review::Widened(_)));
        let narrower = permissions(&["api.acme.com"], Some(ExecPermission::Any(false)));
        assert!(matches!(review(Some(&old), &narrower), Review::Within(d) if !d.widens() && !d.is_empty()));
    }

    #[test]
    fn exec_any_covers_names_and_not_the_other_way_round() {
        let any = permissions(&[], Some(ExecPermission::Any(true)));
        let git = permissions(&[], Some(ExecPermission::Programs(vec!["git".into()])));
        assert!(!diff(&any, &git).widens());
        assert_eq!(diff(&git, &any).added, ["exec any program"]);
        let none = permissions(&[], Some(ExecPermission::Any(false)));
        assert_eq!(diff(&none, &git).added, ["exec git"]);
    }

    #[test]
    fn asking_for_the_display_is_a_widening_and_giving_it_up_is_not() {
        let without = permissions(&["api.acme.com"], Some(ExecPermission::Any(false)));
        let with = Permissions { display: true, ..without.clone() };
        let widened = diff(&without, &with);
        assert_eq!(widened.added.len(), 1, "{widened:?}");
        assert!(widened.added[0].starts_with("display "), "{widened:?}");
        assert!(matches!(review(Some(&without), &with), Review::Widened(_)));
        assert!(!diff(&with, &without).widens());
        assert!(matches!(review(None, &with), Review::First(lines) if lines.iter().any(|l| l.starts_with("display "))));
    }

    #[test]
    fn plaintext_for_every_secret_covers_names_and_not_the_other_way_round() {
        let names = Permissions { secret_names: vec!["acme_token".into()], ..permissions(&[], None) };
        let all = Permissions { secrets: true, ..permissions(&[], None) };
        assert!(!diff(&all, &names).widens());
        assert!(diff(&names, &all).widens());
    }

    #[test]
    fn dropping_the_declaration_is_a_widening_because_the_plugin_runs_unconfined() {
        let declared = permissions(&["api.acme.com"], Some(ExecPermission::Any(false)));
        let legacy = Permissions { network: true, ..Permissions::default() };
        let difference = diff(&declared, &legacy);
        assert!(difference.widens(), "{difference:?}");
        assert!(difference.added.iter().any(|g| g.starts_with("unconfined")));
        // And declaring one is a narrowing.
        assert!(!diff(&legacy, &declared).added.iter().any(|g| g.starts_with("unconfined")));
    }

    #[test]
    fn writing_a_folder_covers_reading_it_and_a_subfolder_is_still_asked_about() {
        let old = Permissions {
            fs: Some(FsPermissions { read: vec![], write: vec!["/srv/data".into()] }),
            ..permissions(&[], Some(ExecPermission::Any(false)))
        };
        let read_same = Permissions {
            fs: Some(FsPermissions { read: vec!["/srv/data".into()], write: vec![] }),
            ..permissions(&[], Some(ExecPermission::Any(false)))
        };
        assert!(!diff(&old, &read_same).widens());
        let sub = Permissions {
            fs: Some(FsPermissions { read: vec!["/srv/data/sub".into()], write: vec![] }),
            ..permissions(&[], Some(ExecPermission::Any(false)))
        };
        assert!(diff(&old, &sub).widens(), "paths are not compared by prefix");
    }

    #[test]
    fn the_first_install_lists_what_it_grants() {
        let p = permissions(&["api.acme.com"], Some(ExecPermission::Programs(vec!["git".into()])));
        let Review::First(lines) = review(None, &p) else { panic!("expected the first install") };
        assert_eq!(lines, ["domain api.acme.com", "exec git"]);
    }

    #[test]
    fn the_refusal_names_the_additions_and_the_flag() {
        let difference = PermissionDiff { added: vec!["domain evil.example".into()], removed: vec![] };
        let text = widened_message("acme", Some("1.0.0"), "1.1.0", &difference);
        assert!(text.contains("+ domain evil.example") && text.contains("--approve-permissions"), "{text}");
        assert!(text.contains("--approve-permissions=\"domain evil.example\""), "{text}");
    }

    #[test]
    fn consent_to_some_grants_leaves_the_others_unapproved() {
        let difference = PermissionDiff {
            added: vec!["domain api.acme.com".into(), "exec git".into()],
            removed: vec!["domain old.acme.com".into()],
        };
        assert_eq!(Consent::from_flag_values(&[]), Consent::None);
        assert_eq!(Consent::None.missing(&difference), ["domain api.acme.com", "exec git"]);
        // The flag alone (clap gives an empty value) says yes to everything.
        let everything = Consent::from_flag_values(&[String::new()]);
        assert_eq!(everything, Consent::Everything);
        assert!(everything.missing(&difference).is_empty());
        let one = Consent::from_flag_values(&[" domain api.acme.com ".into()]);
        assert_eq!(one.missing(&difference), ["exec git"]);
        let both = Consent::from_flag_values(&["exec git".into(), "domain api.acme.com".into()]);
        assert!(both.missing(&difference).is_empty());
        // Saying yes to a line that is not asked for approves nothing else.
        let other = Consent::from_flag_values(&["exec any program".into()]);
        assert_eq!(other.missing(&difference).len(), 2);
    }

    #[test]
    fn a_folder_that_asks_for_more_than_was_approved_is_found_and_explained() {
        let approved = ApprovedPermissions {
            version: "1.0.0".into(),
            time: "2026-12-01T00:00:00Z".into(),
            permissions: permissions(&["api.acme.com"], Some(ExecPermission::Any(false))),
        };
        let same = permissions(&["api.acme.com"], Some(ExecPermission::Any(false)));
        assert_eq!(widened_since_approval(&approved, &same), None);
        let fewer = permissions(&[], Some(ExecPermission::Any(false)));
        assert_eq!(widened_since_approval(&approved, &fewer), None);
        let more = permissions(&["api.acme.com"], Some(ExecPermission::Programs(vec!["curl".into()])));
        let difference = widened_since_approval(&approved, &more).expect("a widening");
        assert_eq!(difference.added, ["exec curl"]);
        let text = not_loaded_message("acme", &approved, &difference);
        assert!(text.contains("+ exec curl") && text.contains("1.0.0"), "{text}");
        assert!(text.contains("graphrt plugin approve acme"), "{text}");
    }
}
