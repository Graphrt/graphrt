//! Hosts named in a plugin's code: registered domains, IP addresses in every spelling a URL parser accepts, and
//! host names that are not plain ASCII.

use std::collections::HashSet;
use std::io::Read;
use std::sync::OnceLock;

/// What a host in a URL is.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Host {
    /// A name, as its registered domain (`slack.com` for `api.slack.com`, `evil.s3.amazonaws.com` stays whole
    /// because the public suffix list has `s3.amazonaws.com`).
    Name(String),
    /// An IP address as text. `public` is false for loopback, private and link local ranges.
    Ip { text: String, public: bool },
    /// A name with characters outside ASCII (an IDN or a look-alike): it is recorded as written.
    NonAscii(String),
}

/// The public suffix list, ICANN and private sections (`com`, `co.uk`, `s3.amazonaws.com`, `github.io`), as the
/// `rules.txt` of the `psl` crate at 2.1.274 (data of publicsuffix.org, MPL-2.0), deflated: 45 KiB against the
/// 640 KiB the `psl` crate compiles to. The test `matches_the_psl_crate` compares the two.
const RULES: &[u8] = include_bytes!("../data/public_suffix_rules.txt.gz");

struct Rules {
    exact: HashSet<String>,
    wildcard: HashSet<String>,
    exception: HashSet<String>,
}

fn rules() -> &'static Rules {
    static RULES_ONCE: OnceLock<Rules> = OnceLock::new();
    RULES_ONCE.get_or_init(|| {
        let mut text = String::new();
        // The data is part of the binary: if it cannot be read the list is empty and every host stands for itself
        // plus its last label, which is the rule of a list without entries.
        let _ = flate2::read::GzDecoder::new(RULES).read_to_string(&mut text);
        let mut rules = Rules { exact: HashSet::new(), wildcard: HashSet::new(), exception: HashSet::new() };
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("*.") {
                rules.wildcard.insert(rest.to_owned());
            } else if let Some(rest) = line.strip_prefix('!') {
                rules.exception.insert(rest.to_owned());
            } else if !line.is_empty() {
                rules.exact.insert(line.to_owned());
            }
        }
        rules
    })
}

/// How many labels of `labels` (the host split at dots) are its public suffix.
fn suffix_labels(labels: &[&str]) -> usize {
    let rules = rules();
    let count = labels.len();
    let mut longest = 1;
    for start in 0..count {
        let candidate = labels.get(start..).unwrap_or(&[]).join(".");
        if rules.exception.contains(&candidate) {
            // An exception rule prevails: its suffix is the rule without its first label.
            return count - start - 1;
        }
        if rules.exact.contains(&candidate) {
            longest = longest.max(count - start);
        }
        let parent = labels.get(start + 1..).unwrap_or(&[]).join(".");
        if start + 1 < count && rules.wildcard.contains(&parent) {
            longest = longest.max(count - start);
        }
    }
    longest
}

/// The registered domain of a host name (see [`Host::Name`]): its public suffix and one more label. A host that is
/// itself a public suffix stands for itself.
pub(crate) fn registered_domain(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let labels: Vec<&str> = host.split('.').collect();
    let suffix = suffix_labels(&labels);
    if labels.len() <= suffix {
        return host;
    }
    labels.get(labels.len() - suffix - 1..).unwrap_or(&[]).join(".")
}

/// File extensions that are also top level domains: `README.md` is a file, not a host.
const FILE_LIKE: [&str; 9] = ["md", "sh", "py", "rs", "pl", "rb", "cc", "so", "ps"];

/// The registered domain, when `text` is nothing but a host name that ends in a public suffix (`api.example.com`,
/// not `index.js`, not `1.2.3`, not a sentence).
pub(crate) fn host_like(text: &str) -> Option<String> {
    if text.len() < 4
        || text.len() > 253
        || !text.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
    {
        return None;
    }
    let labels: Vec<&str> = text.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|label| label.is_empty() || label.starts_with('-') || label.ends_with('-'))
    {
        return None;
    }
    let last = labels.last()?.to_ascii_lowercase();
    if last.len() < 2 || !last.bytes().all(|byte| byte.is_ascii_alphabetic()) || FILE_LIKE.contains(&last.as_str()) {
        return None;
    }
    if !rules().exact.contains(&last) {
        return None;
    }
    let registered = registered_domain(text);
    registered.contains('.').then_some(registered)
}

/// Classifies the host of a URL. `raw` is the text between `://` and the next `/`, `?` or `#`, user info and port
/// included.
pub(crate) fn classify(raw: &str) -> Option<Host> {
    let authority = raw.rsplit('@').next().unwrap_or(raw);
    let normalised: String =
        authority.chars().map(|ch| if matches!(ch, '\u{3002}' | '\u{ff0e}' | '\u{ff61}') { '.' } else { ch }).collect();
    if let Some(rest) = normalised.strip_prefix('[') {
        let inside = rest.split(']').next().unwrap_or("");
        return Some(Host::Ip { text: inside.to_ascii_lowercase(), public: public_ipv6(inside) });
    }
    let host = match normalised.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|ch| ch.is_ascii_digit()) => host,
        _ => normalised.as_str(),
    };
    let host = host.trim_end_matches('.');
    if host.is_empty() {
        return None;
    }
    if !host.is_ascii() {
        return Some(Host::NonAscii(host.to_owned()));
    }
    if !host.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | '%')) {
        return None;
    }
    if let Some(address) = parse_ipv4(host) {
        return Some(Host::Ip { text: dotted(address), public: public_ipv4(address) });
    }
    Some(Host::Name(registered_domain(host)))
}

fn dotted(address: u32) -> String {
    let [a, b, c, d] = address.to_be_bytes();
    format!("{a}.{b}.{c}.{d}")
}

/// The IPv4 address a URL parser reads from `host`: dotted decimal, but also one number (`134744072`), hex
/// (`0x08080808`), octal (`0100`) and fewer than four parts (`127.1`).
fn parse_ipv4(host: &str) -> Option<u32> {
    let parts: Vec<&str> = host.split('.').collect();
    let last = parts.last()?;
    // A host is an address when its last label is a number (decimal, hex or octal).
    if !(last.starts_with("0x")
        || last.starts_with("0X")
        || last.chars().all(|ch| ch.is_ascii_digit()) && !last.is_empty())
    {
        return None;
    }
    if parts.len() > 4 {
        return None;
    }
    let mut numbers = Vec::new();
    for part in &parts {
        numbers.push(parse_ipv4_number(part)?);
    }
    let (head, tail) = numbers.split_at(numbers.len() - 1);
    let tail = *tail.first()?;
    if head.iter().any(|number| *number > 255) {
        return None;
    }
    let limit = 256_u64.checked_pow(u32::try_from(5 - numbers.len()).ok()?)?;
    if tail >= limit {
        return None;
    }
    let mut address = tail;
    for (index, number) in head.iter().enumerate() {
        address += number * 256_u64.pow(u32::try_from(3 - index).ok()?);
    }
    u32::try_from(address).ok()
}

fn parse_ipv4_number(part: &str) -> Option<u64> {
    if part.is_empty() {
        return None;
    }
    if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
        return if hex.is_empty() { Some(0) } else { u64::from_str_radix(hex, 16).ok() };
    }
    if part.len() > 1 && part.starts_with('0') {
        return u64::from_str_radix(part, 8).ok();
    }
    part.parse().ok()
}

/// Loopback, private, link local (the cloud metadata address included, it is not "private" to a plugin) and
/// unspecified ranges are not public. The metadata address is public on purpose: a plugin has no reason to
/// ask for it.
fn public_ipv4(address: u32) -> bool {
    let [a, b, _, _] = address.to_be_bytes();
    if address == u32::from_be_bytes([169, 254, 169, 254]) {
        return true;
    }
    !(a == 10
        || a == 127
        || a == 0
        || (a == 192 && b == 168)
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b)))
}

fn public_ipv6(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let lower = lower.split('%').next().unwrap_or("");
    !(lower == "::1"
        || lower == "::"
        || lower.starts_with("fe8")
        || lower.starts_with("fe9")
        || lower.starts_with("fea")
        || lower.starts_with("feb")
        || lower.starts_with("fc")
        || lower.starts_with("fd"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(host: &str) -> Option<(String, bool)> {
        match classify(host)? {
            Host::Ip { text, public } => Some((text, public)),
            _ => None,
        }
    }

    #[test]
    fn names_become_registered_domains_with_the_public_suffix_list() {
        assert_eq!(classify("api.slack.com"), Some(Host::Name("slack.com".into())));
        assert_eq!(classify("evil.s3.amazonaws.com"), Some(Host::Name("evil.s3.amazonaws.com".into())));
        assert_eq!(classify("good.s3.amazonaws.com:443"), Some(Host::Name("good.s3.amazonaws.com".into())));
        assert_eq!(classify("a.b.example.co.uk"), Some(Host::Name("example.co.uk".into())));
        assert_eq!(classify("x.blob.core.windows.net"), Some(Host::Name("x.blob.core.windows.net".into())));
        assert_eq!(
            classify("user:pw@api.slack.com/x".split('/').next().unwrap_or("")),
            Some(Host::Name("slack.com".into()))
        );
    }

    #[test]
    fn matches_the_psl_crate() {
        // Every rule, with and without a label in front and behind, gives what the psl crate gives.
        let text =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/data/public_suffix_rules.txt")).unwrap();
        let mut checked = 0;
        for line in text.lines().filter(|line| !line.is_empty()) {
            let rule = line.trim_start_matches(['*', '!']).trim_start_matches('.');
            // The bare name behind a wildcard (`ex.futurecms.at` for `*.ex.futurecms.at`) is where the psl crate
            // departs from the algorithm of publicsuffix.org, which this follows.
            let bare = (!line.starts_with('*')).then(|| rule.to_owned());
            for host in bare.into_iter().chain([format!("a.{rule}"), format!("b.a.{rule}"), format!("x.y.b.a.{rule}")])
            {
                let expected = psl::domain_str(&host).map_or(host.clone(), str::to_owned);
                assert_eq!(registered_domain(&host), expected, "{host}");
                checked += 1;
            }
        }
        assert!(checked > 40_000, "{checked}");
        for host in [
            "localhost",
            "example",
            "a.b.c.d.e",
            "www.ck",
            "www.www.ck",
            "foo.ck",
            "a.foo.ck",
            "city.kobe.jp",
            "x.city.kobe.jp",
            "co.uk",
            "uk",
        ] {
            assert_eq!(registered_domain(host), psl::domain_str(host).map_or(host.to_owned(), str::to_owned), "{host}");
        }
    }

    #[test]
    fn the_embedded_list_is_the_text_next_to_it() {
        let text = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/data/public_suffix_rules.txt")).unwrap();
        let mut inflated = Vec::new();
        flate2::read::GzDecoder::new(RULES).read_to_end(&mut inflated).unwrap();
        assert_eq!(inflated, text);
    }

    #[test]
    fn every_spelling_of_an_address_is_found() {
        assert_eq!(ip("134744072"), Some(("8.8.8.8".into(), true)));
        assert_eq!(ip("0x08080808"), Some(("8.8.8.8".into(), true)));
        assert_eq!(ip("0x7f.1"), Some(("127.0.0.1".into(), false)));
        assert_eq!(ip("127.1"), Some(("127.0.0.1".into(), false)));
        assert_eq!(ip("010.0.0.1"), Some(("8.0.0.1".into(), true)));
        assert_eq!(ip("[2606:4700::1111]"), Some(("2606:4700::1111".into(), true)));
        assert_eq!(ip("[::1]:8080"), Some(("::1".into(), false)));
        assert_eq!(ip("169.254.169.254"), Some(("169.254.169.254".into(), true)));
        assert_eq!(ip("192.168.1.1"), Some(("192.168.1.1".into(), false)));
    }

    #[test]
    fn look_alike_dots_and_non_ascii_names_are_not_trusted() {
        assert_eq!(classify("evil\u{3002}example-evil.io"), Some(Host::Name("example-evil.io".into())));
        assert_eq!(classify("sl\u{0430}ck.com"), Some(Host::NonAscii("sl\u{0430}ck.com".into())));
        assert_eq!(classify("999999999999"), Some(Host::Name("999999999999".into())));
    }
}
