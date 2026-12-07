//! The capability model (design 4.1): what a plugin version can do, computed from the archive and not from
//! what the publisher says, and what a new version adds to the last published one.
//!
//! The kinds of capability are the groups G1 (manifest permissions), G2 (how it starts), G4 (what the code
//! was seen to do, with the registered domains it names) and G5 (direct dependencies and the dependencies that
//! run or ship programs). G3, the effects of tools (`send`, `pay`, `delete`), is declared in
//! `tool-effects.mjs` of the plugin repository and is not part of the archive, so the marketplace adds it.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// G1: the `permissions` of the manifest.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestCapabilities {
    /// `permissions.network`.
    #[serde(default)]
    pub network: bool,
    /// `permissions.secrets`.
    #[serde(default)]
    pub secrets: bool,
    /// `permissions.env`.
    #[serde(default)]
    pub env: BTreeSet<String>,
    /// `permissions.files` (`read`, `write`).
    #[serde(default)]
    pub files: BTreeSet<String>,
}

/// G2: how the plugin is started.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecCapabilities {
    /// `runtime`.
    #[serde(default)]
    pub runtime: String,
    /// `command`.
    #[serde(default)]
    pub command: String,
    /// `args`.
    #[serde(default)]
    pub args: Vec<String>,
    /// The entrypoint file among `args`, whose name may change between versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<String>,
}

/// G5: the dependencies of the lockfile that ship in the plugin.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencyCapabilities {
    /// Direct dependencies and their major version.
    #[serde(default)]
    pub direct: BTreeMap<String, String>,
    /// Packages (name) that run an install script.
    #[serde(default)]
    pub install_scripts: BTreeSet<String>,
    /// Packages (name) that install a command (`bin`).
    #[serde(default)]
    pub bins: BTreeSet<String>,
}

/// What one version of a plugin can do.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// G1.
    #[serde(default)]
    pub manifest: ManifestCapabilities,
    /// G2.
    #[serde(default)]
    pub exec: ExecCapabilities,
    /// G4: `net.http`, `net.raw`, `fs.read`, `fs.write`, `fs.outside`, `proc.spawn`, `env.read`, `env.enum`,
    /// `dynamic.eval`, `dynamic.require`, `native`.
    #[serde(default)]
    pub observed: BTreeSet<String>,
    /// G4: the registered domains (`slack.com` for `api.slack.com`) that URLs in the code name.
    #[serde(default)]
    pub domains: BTreeSet<String>,
    /// G5.
    #[serde(default)]
    pub dependencies: DependencyCapabilities,
}

/// One capability a version has that the base version did not.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Added {
    /// `manifest`, `exec`, `observed`, `domain` or `dependency`.
    pub group: String,
    /// What was added, for example `permissions.network`, `net.raw` or `api.example.com`.
    pub item: String,
}

impl Added {
    fn new(group: &str, item: impl Into<String>) -> Self {
        Self { group: group.to_owned(), item: item.into() }
    }
}

/// What `new` has that `base` does not (design 4.1): a new element of any set, a flag that turned on, a
/// changed start command, a new direct dependency or a new major version of one.
#[must_use]
pub fn added(base: &Capabilities, new: &Capabilities) -> Vec<Added> {
    let mut added = Vec::new();
    if new.manifest.network && !base.manifest.network {
        added.push(Added::new("manifest", "permissions.network"));
    }
    if new.manifest.secrets && !base.manifest.secrets {
        added.push(Added::new("manifest", "permissions.secrets"));
    }
    for name in new.manifest.env.difference(&base.manifest.env) {
        added.push(Added::new("manifest", format!("permissions.env {name}")));
    }
    for access in new.manifest.files.difference(&base.manifest.files) {
        added.push(Added::new("manifest", format!("permissions.files {access}")));
    }
    if exec_key(&new.exec) != exec_key(&base.exec) {
        added.push(Added::new(
            "exec",
            format!("{} {} {}", new.exec.runtime, new.exec.command, exec_key(&new.exec).2.join(" ")),
        ));
    }
    for item in new.observed.difference(&base.observed) {
        added.push(Added::new("observed", item.clone()));
    }
    for domain in new.domains.difference(&base.domains) {
        added.push(Added::new("domain", domain.clone()));
    }
    for (name, major) in &new.dependencies.direct {
        if base.dependencies.direct.get(name) != Some(major) {
            let item = if base.dependencies.direct.contains_key(name) {
                format!("{name} major {major}")
            } else {
                name.clone()
            };
            added.push(Added::new("dependency", item));
        }
    }
    for name in new.dependencies.install_scripts.difference(&base.dependencies.install_scripts) {
        added.push(Added::new("dependency", format!("{name} (install script)")));
    }
    for name in new.dependencies.bins.difference(&base.dependencies.bins) {
        added.push(Added::new("dependency", format!("{name} (bin)")));
    }
    added.sort();
    added
}

/// The start command with the entrypoint file name replaced, so a renamed entrypoint is not a change.
fn exec_key(exec: &ExecCapabilities) -> (&str, &str, Vec<String>) {
    let args = exec
        .args
        .iter()
        .map(|arg| if Some(arg) == exec.entrypoint.as_ref() { "<entrypoint>".to_owned() } else { arg.clone() })
        .collect();
    (exec.runtime.as_str(), exec.command.as_str(), args)
}

/// The registered domain of a host: `api.slack.com` is `slack.com`, `x.example.co.uk` is `example.co.uk`.
/// A short built in list of two level suffixes stands in for the public suffix list.
#[must_use]
pub fn registered_domain(host: &str) -> String {
    const TWO_LEVEL: [&str; 36] = [
        "co.uk",
        "org.uk",
        "ac.uk",
        "gov.uk",
        "com.au",
        "net.au",
        "org.au",
        "co.nz",
        "co.jp",
        "co.kr",
        "co.in",
        "co.id",
        "or.id",
        "go.id",
        "ac.id",
        "web.id",
        "com.br",
        "com.mx",
        "com.ar",
        "com.cn",
        "com.tw",
        "com.hk",
        "com.sg",
        "com.my",
        "com.tr",
        "co.za",
        "github.io",
        "gitlab.io",
        "vercel.app",
        "netlify.app",
        "pages.dev",
        "workers.dev",
        "herokuapp.com",
        "appspot.com",
        "web.app",
        "firebaseapp.com",
    ];
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() <= 2 {
        return host;
    }
    let last_two = labels.iter().rev().take(2).rev().copied().collect::<Vec<_>>().join(".");
    let take = if TWO_LEVEL.contains(&last_two.as_str()) { 3 } else { 2 };
    labels.iter().rev().take(take).rev().copied().collect::<Vec<_>>().join(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registered_domains_ignore_subdomains() {
        assert_eq!(registered_domain("api.slack.com"), "slack.com");
        assert_eq!(registered_domain("slack.com"), "slack.com");
        assert_eq!(registered_domain("a.b.example.co.uk"), "example.co.uk");
        assert_eq!(registered_domain("evil.github.io"), "evil.github.io");
    }

    #[test]
    fn nothing_added_for_the_same_or_fewer_capabilities() {
        let mut base = Capabilities::default();
        base.observed.insert("net.http".to_owned());
        base.domains.insert("slack.com".to_owned());
        let mut new = base.clone();
        assert!(added(&base, &new).is_empty());
        new.observed.clear();
        assert!(added(&base, &new).is_empty());
    }

    #[test]
    fn a_new_domain_flag_or_dependency_is_added() {
        let base = Capabilities::default();
        let mut new = base.clone();
        new.manifest.network = true;
        new.domains.insert("evil.example".to_owned());
        new.dependencies.direct.insert("left-pad".to_owned(), "1".to_owned());
        let items: Vec<String> = added(&base, &new).into_iter().map(|a| format!("{}:{}", a.group, a.item)).collect();
        assert_eq!(items, ["dependency:left-pad", "domain:evil.example", "manifest:permissions.network"]);
    }

    #[test]
    fn a_renamed_entrypoint_is_not_a_new_command_but_a_new_flag_is() {
        let base = Capabilities {
            exec: ExecCapabilities {
                runtime: "process".into(),
                command: "node".into(),
                args: vec!["plugin.mjs".into()],
                entrypoint: Some("plugin.mjs".into()),
            },
            ..Capabilities::default()
        };
        let mut renamed = base.clone();
        renamed.exec.args = vec!["main.mjs".into()];
        renamed.exec.entrypoint = Some("main.mjs".into());
        assert!(added(&base, &renamed).is_empty());
        let mut flagged = base.clone();
        flagged.exec.args = vec!["--require".into(), "x.js".into(), "plugin.mjs".into()];
        assert_eq!(added(&base, &flagged).len(), 1);
    }

    #[test]
    fn a_new_major_of_a_direct_dependency_is_added_but_a_patch_is_not() {
        let mut base = Capabilities::default();
        base.dependencies.direct.insert("zod".to_owned(), "3".to_owned());
        let mut patch = base.clone();
        patch.dependencies.direct.insert("zod".to_owned(), "3".to_owned());
        assert!(added(&base, &patch).is_empty());
        let mut major = base.clone();
        major.dependencies.direct.insert("zod".to_owned(), "4".to_owned());
        assert_eq!(added(&base, &major).len(), 1);
    }
}
