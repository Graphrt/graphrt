//! Text that comes from a server or an archive, made safe to print to a terminal.
//!
//! A terminal acts on what it is given: an escape sequence moves the cursor, clears a line, changes the title of the window
//! or turns a text into a link; a bidi control makes a name read backwards; a line break makes a line that the program never
//! printed. Everything `graphrt plugin publish` prints that the marketplace or the plugin sent (`--status`, the preflight,
//! the messages of a refusal) goes through the functions here, and nothing else prints such a text:
//!
//! - [`clean`]: one value on one line. Control characters (C0, DEL, C1), the format characters (bidi, zero width,
//!   tags), the line and paragraph separators and every white space become a space or a `?`, and the value is cut.
//! - [`known`]: a value that should be one of a list (a status, a class) is that, or `unknown`.
//! - [`code`]: a rule code is `a-z`, `0-9`, `.`, `_` and `-` in at most 64 characters, or `unknown`.
//! - [`https_url`]: an address is printed only when it is `https` to the host that is expected.
//! - [`total`]: the whole of an output is cut.

/// The longest value printed, in characters.
pub const MAX_VALUE: usize = 300;
/// The longest text printed for one submission or one preflight, in bytes.
pub const MAX_TOTAL: usize = 32 * 1024;

/// Whether a character is one a terminal acts on or that hides what a text says: control (C0, DEL, C1), format (bidi,
/// zero width, tag), line and paragraph separator. The same set as the manifest text rules of the scan
/// (`graphrt_plugin_scan::is_invisible_text_char`, which a test compares this to).
#[must_use]
pub fn unsafe_char(ch: char) -> bool {
    if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
        return true;
    }
    matches!(u32::from(ch),
        0x00ad | 0x0600..=0x0605 | 0x061c | 0x06dd | 0x070f | 0x0890..=0x0891 | 0x08e2 | 0x180e | 0x200b..=0x200f | 0x202a..=0x202e
        | 0x2060..=0x2064 | 0x2066..=0x206f | 0xfeff | 0xfff9..=0xfffb | 0x110bd | 0x110cd | 0x13430..=0x1343f
        | 0x1bca0..=0x1bca3 | 0x1d173..=0x1d17a | 0xe0001 | 0xe0020..=0xe007f)
}

/// One value on one line: white space (line breaks included) is one space, every other unsafe character is `?`, the value
/// is at most `MAX_VALUE` characters and ends with `…` when it was cut.
#[must_use]
pub fn clean(text: &str) -> String {
    clean_max(text, MAX_VALUE)
}

/// [`clean`] with another length.
#[must_use]
pub fn clean_max(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    let mut space = true;
    for ch in text.chars() {
        if count >= max {
            out.push('…');
            return out;
        }
        if ch.is_whitespace() {
            if !space {
                out.push(' ');
                count += 1;
            }
            space = true;
            continue;
        }
        space = false;
        out.push(if unsafe_char(ch) { '?' } else { ch });
        count += 1;
    }
    out.trim_end().to_owned()
}

/// A path, cleaned: the names in it are the user's, and a name can hold anything.
#[must_use]
pub fn path(path: &std::path::Path) -> String {
    clean(&path.display().to_string())
}

/// The message of an error, cleaned: it can quote what a file holds (a name in a manifest, a key in a JSON).
#[must_use]
pub fn message(error: &dyn std::fmt::Display) -> String {
    clean_max(&error.to_string(), 600)
}

/// `value` when it is in `list`, else `unknown`.
#[must_use]
pub fn known(value: &str, list: &[&str]) -> String {
    if list.contains(&value) { value.to_owned() } else { "unknown".to_owned() }
}

/// A rule code (`secret.github`), else `unknown`.
#[must_use]
pub fn code(value: &str) -> String {
    let shaped = !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-'));
    if shaped { value.to_owned() } else { "unknown".to_owned() }
}

/// An address that is `https` to `host` (and nothing but printable ASCII), else `None`.
#[must_use]
pub fn https_url(value: &str, host: &str) -> Option<String> {
    let rest = value.strip_prefix("https://")?;
    let (authority, _) = rest.split_once('/').unwrap_or((rest, ""));
    let plain = value.len() <= 300 && value.bytes().all(|byte| byte.is_ascii_graphic());
    (plain && authority == host).then(|| value.to_owned())
}

/// A text of at most `max` bytes: cut at a character, with a line that says so.
#[must_use]
pub fn total(text: String, max: usize) -> String {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut cut = text.get(..end).unwrap_or_default().to_owned();
    if let Some(at) = cut.rfind('\n') {
        cut.truncate(at + 1);
    }
    cut.push_str("... (the rest was cut)\n");
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_one_line_without_anything_a_terminal_acts_on() {
        assert_eq!(clean("a\u{1b}[31mb\nc\r\nd\te"), "a?[31mb c d e");
        assert_eq!(clean("x\u{1b}]0;title\u{7}y"), "x?]0;title?y");
        assert_eq!(clean("a\u{85}b\u{9b}31m"), "a b?31m");
        assert_eq!(clean("a\u{202e}b\u{2066}c\u{2028}d\u{2029}e\u{200b}f\u{feff}g\u{7f}"), "a?b?c d e?f?g?");
        assert_eq!(clean("  spaced   out  "), "spaced out");
        assert_eq!(clean(&"é".repeat(400)).chars().count(), MAX_VALUE + 1);
        assert!(clean(&"A".repeat(3_000_000)).len() < 1000);
    }

    #[test]
    fn enums_codes_and_addresses_are_checked_against_what_they_should_be() {
        assert_eq!(known("pending", &["pending", "rejected"]), "pending");
        assert_eq!(known("rejected\u{1b}[0m", &["pending", "rejected"]), "unknown");
        assert_eq!(code("secret.github"), "secret.github");
        assert_eq!(code("secret.github\u{1b}[0m"), "unknown");
        assert_eq!(code(""), "unknown");
        assert_eq!(code(&"a".repeat(65)), "unknown");
        assert_eq!(
            https_url("https://github.com/Graphrt/graphrt-plugins/pull/9", "github.com").unwrap(),
            "https://github.com/Graphrt/graphrt-plugins/pull/9"
        );
        for bad in [
            "http://github.com/x",
            "https://evil.example/x",
            "https://github.com.evil.example/x",
            "https://github.com@evil.example/x",
            "https://github.com/x\u{1b}[31m",
            "https://github.com/x y",
            "javascript:alert(1)",
            "",
        ] {
            assert!(https_url(bad, "github.com").is_none(), "{bad}");
        }
    }

    #[test]
    fn a_long_output_is_cut_at_a_line() {
        let text: String = (0..10_000).map(|n| format!("line {n}\n")).collect();
        let cut = total(text, 1000);
        assert!(cut.len() < 1100 && cut.ends_with("(the rest was cut)\n"), "{}", cut.len());
        assert_eq!(total("short\n".to_owned(), 1000), "short\n");
    }

    #[cfg(feature = "plugin-check")]
    #[test]
    fn the_set_is_the_one_of_the_manifest_text_rules_of_the_scan() {
        for code in 0..=0x10_ffff_u32 {
            if let Some(ch) = char::from_u32(code) {
                assert_eq!(unsafe_char(ch), graphrt_plugin_scan::is_invisible_text_char(ch), "U+{code:04X}");
            }
        }
    }
}
