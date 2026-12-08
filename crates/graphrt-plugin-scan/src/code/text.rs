//! What the strings of a file say: embedded binaries, paths and hosts.

use crate::finding::Class;
use crate::fold::base64_decode;
use crate::host::{Host, classify, host_like};

use super::Rules;
use super::helpers::{is_sensitive_path, is_windows_drive, shorten};
use super::lists::{IGNORED_HOSTS, OUTSIDE_ROOTS, OUTSIDE_ROOTS_DEEP, SYSTEM_ROOTS};

impl Rules {
    pub(super) fn on_string(&mut self, text: &str, line: u32) {
        if text.len() <= 300 && !text.is_empty() {
            self.add_mention(text.to_owned());
        }
        if text.starts_with("$file") {
            self.out.uses_files = true;
        }
        if text == "base64" {
            self.flags.decoder = true;
        }
        if !self.domains_full() {
            self.hosts(text, line);
        }
        if self.host_candidates.len() < 2000
            && !self.domains_full()
            && let Some(domain) = host_like(text)
        {
            self.host_candidates.push(domain);
        }
        self.paths(text, line);
        self.embedded_binary(text, line);
    }

    /// A long base64 string whose first bytes are an executable.
    fn embedded_binary(&mut self, text: &str, line: u32) {
        if text.len() < 64
            || !text.bytes().take(700).all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
        {
            return;
        }
        let head: String = text.chars().take(700).collect();
        if let Some(bytes) = base64_decode(&head)
            && let Some(kind) = crate::files::binary_kind(&bytes)
        {
            self.push("file.binary", Class::Block, Some(line), format!("a base64 string holds {kind}"));
        }
    }

    fn paths(&mut self, text: &str, line: u32) {
        // A URL is a host, not a file: `https://x.aws.cloud/...` does not name `.aws`.
        if text.contains("://") || text.len() >= 300 {
            return;
        }
        let sensitive = is_sensitive_path(text);
        let mut segments = text.strip_prefix('/').unwrap_or("\u{0}").split('/');
        let root = segments.next().unwrap_or("");
        let deeper = segments.next().is_some_and(|rest| !rest.is_empty());
        let outside = OUTSIDE_ROOTS.contains(&root)
            || (deeper && OUTSIDE_ROOTS_DEEP.contains(&root))
            || text.starts_with("file:")
            || text.starts_with("\\\\")
            || text.starts_with("~/")
            || text == "~"
            || text.contains("AppData")
            || text.contains("Library/Keychains")
            || is_windows_drive(text);
        let system = SYSTEM_ROOTS.contains(&root);
        if sensitive || outside {
            self.out.observed.insert("fs.outside");
            if sensitive {
                self.sensitive_line.get_or_insert(line);
            }
            let what = if sensitive { "a credential or browser profile location" } else { "a path outside the plugin" };
            self.push("code.fs_outside", Class::Review, Some(line), format!("names {what} (`{}`)", shorten(text)));
        } else if system {
            self.out.observed.insert("fs.outside");
            self.push("code.fs_outside", Class::Info, Some(line), format!("names a system path (`{}`)", shorten(text)));
        }
    }

    fn hosts(&mut self, text: &str, line: u32) {
        let mut rest = text;
        while let Some(at) = rest.find("://") {
            let scheme_start =
                rest.get(..at).unwrap_or("").rfind(|ch: char| !ch.is_ascii_alphabetic()).map_or(0, |p| p + 1);
            let scheme = rest.get(scheme_start..at).unwrap_or("").to_ascii_lowercase();
            let after = rest.get(at + 3..).unwrap_or("");
            rest = after;
            if !matches!(scheme.as_str(), "http" | "https" | "ws" | "wss" | "ftp") {
                continue;
            }
            let raw = after.split(['/', '?', '#', ' ', '"', '\'', '\\']).next().unwrap_or("");
            let Some(host) = classify(raw) else { continue };
            let kind = if scheme.starts_with("ws") { "net.raw" } else { "net.http" };
            match host {
                Host::Name(domain) => {
                    if IGNORED_HOSTS
                        .iter()
                        .any(|ignored| domain == *ignored || domain.ends_with(&format!(".{ignored}")))
                        || !domain.contains('.')
                    {
                        continue;
                    }
                    self.net(kind);
                    self.add_domain(domain);
                }
                Host::Ip { text, public } => {
                    if !public {
                        continue;
                    }
                    self.net(kind);
                    self.push(
                        "code.net_host",
                        Class::Review,
                        Some(line),
                        format!("talks to the IP address {text} instead of a named host"),
                    );
                    self.add_domain(text);
                }
                Host::NonAscii(name) => {
                    self.net(kind);
                    self.push(
                        "code.net_host",
                        Class::Review,
                        Some(line),
                        format!("talks to a host whose name has characters outside ASCII (`{}`)", shorten(&name)),
                    );
                    self.add_domain(name);
                }
            }
        }
    }
}
