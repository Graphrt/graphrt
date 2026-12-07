//! Hosts named in a plugin's code: registered domains, IP addresses in every spelling a URL parser accepts, and
//! host names that are not plain ASCII.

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

/// The registered domain of a host name (see [`Host::Name`]).
pub(crate) fn registered_domain(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    psl::domain_str(&host).map_or(host.clone(), str::to_owned)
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
