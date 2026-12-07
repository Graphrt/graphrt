//! Layer 4: secrets left in the archive.
//!
//! `block` only for formats with a fixed prefix and an exact length (a cloud key pair, a source host token, a
//! private key with a body), the ones nobody ships on purpose. Vendor documentation keys and obvious
//! placeholders are `info`. A long random looking value assigned to a name that says secret is `review`.
//! Nothing here asks a service whether a secret works: a scanner must not use someone else's credentials.

use crate::finding::{Class, Finding};

const MAX_PER_CODE_AND_FILE: usize = 5;
const MAX_GENERIC_LINE: usize = 2000;

const PLACEHOLDER_WORDS: [&str; 13] = [
    "example",
    "xxxx",
    "your",
    "changeme",
    "placeholder",
    "dummy",
    "sample",
    "fake",
    "redacted",
    "0000000",
    "1234567",
    "abcdefgh",
    "<",
];

/// Bytes the search for the secret next to an AWS key id may read in one file. A file of nothing but key ids
/// would otherwise make the scanner read every byte about forty times. Past the budget the search stops, and the
/// file is reported as not fully read.
const PAIR_SEARCH_BUDGET: usize = 512 * 1024;

/// Scans one file. `false` when the work budget ran out, so the file was not read to the end.
pub(crate) fn scan(path: &str, data: &[u8], findings: &mut Vec<Finding>) -> bool {
    let first = findings.len();
    let mut budget = PAIR_SEARCH_BUDGET;
    let mut exhausted = false;
    let mut per_code: Vec<(&'static str, usize)> = Vec::new();
    let mut report = |findings: &mut Vec<Finding>, code: &'static str, class: Class, offset: usize, message: String| {
        let count = per_code.iter_mut().find(|entry| entry.0 == code);
        match count {
            Some(entry) if entry.1 >= MAX_PER_CODE_AND_FILE => return,
            Some(entry) => entry.1 += 1,
            None => per_code.push((code, 1)),
        }
        findings.push(Finding::new(code, class, message).at(path, Some(line_of(data, offset))));
    };
    let mut index = 0;
    while let Some(&byte) = data.get(index) {
        let boundary_before = index == 0 || data.get(index - 1).is_none_or(|prev| !is_word(*prev));
        match byte {
            b'A' if boundary_before => {
                if let Some(end) = aws_key(data, index) {
                    // When the work budget of the pair search is spent the rest of the file is still read for every
                    // other kind of secret, and the file is reported as not fully read.
                    if !aws(data, index, end, &mut budget, &mut report, findings) {
                        exhausted = true;
                    }
                    index = end;
                    continue;
                }
                if let Some(end) = google_key(data, index) {
                    token_finding(data, index, end, "secret.google", "a Google API key", &mut report, findings);
                    index = end;
                    continue;
                }
            }
            b'g' if boundary_before => {
                if let Some(end) = github_token(data, index) {
                    token_finding(data, index, end, "secret.github", "a GitHub token", &mut report, findings);
                    index = end;
                    continue;
                }
            }
            b'h' => {
                if let Some(end) = slack_webhook(data, index) {
                    token_finding(data, index, end, "secret.slack", "a Slack webhook URL", &mut report, findings);
                    index = end;
                    continue;
                }
            }
            b'x' if boundary_before => {
                if let Some(end) = slack_token(data, index) {
                    token_finding(data, index, end, "secret.slack", "a Slack token", &mut report, findings);
                    index = end;
                    continue;
                }
            }
            b's' | b'r' if boundary_before => {
                if let Some(end) = stripe_key(data, index) {
                    token_finding(data, index, end, "secret.stripe", "a live Stripe key", &mut report, findings);
                    index = end;
                    continue;
                }
                if let Some((end, code, what)) = llm_key(data, index) {
                    token_finding(data, index, end, code, what, &mut report, findings);
                    index = end;
                    continue;
                }
            }
            b'n' if boundary_before => {
                if let Some(end) = npm_token(data, index) {
                    token_finding(data, index, end, "secret.npm", "an npm token", &mut report, findings);
                    index = end;
                    continue;
                }
            }
            b'-' => {
                if let Some(end) = private_key(data, index, &mut report, findings) {
                    index = end;
                    continue;
                }
            }
            _ => {}
        }
        index += 1;
    }
    if exhausted {
        findings.push(
            Finding::new(
                "secret.incomplete",
                Class::Review,
                "the file holds so many key ids that the search for the secrets next to them was stopped, so it was not read to the end",
            )
            .at(path, None),
        );
    }
    let taken: Vec<u32> = findings.iter().skip(first).filter_map(|finding| finding.line).collect();
    generic(path, data, &taken, findings);
    !exhausted
}

type Report<'a> = dyn FnMut(&mut Vec<Finding>, &'static str, Class, usize, String) + 'a;

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn line_of(data: &[u8], offset: usize) -> u32 {
    let newlines = data.get(..offset).unwrap_or(&[]).iter().filter(|byte| **byte == b'\n').count();
    u32::try_from(newlines + 1).unwrap_or(u32::MAX)
}

fn starts_with_at(data: &[u8], index: usize, prefix: &[u8]) -> bool {
    data.get(index..index + prefix.len()) == Some(prefix)
}

/// The end of the run of bytes at `from` that satisfy `pred`.
fn run_end(data: &[u8], from: usize, pred: impl Fn(u8) -> bool) -> usize {
    let mut end = from;
    while data.get(end).is_some_and(|byte| pred(*byte)) {
        end += 1;
    }
    end
}

fn token_text(data: &[u8], start: usize, end: usize) -> String {
    String::from_utf8_lossy(data.get(start..end).unwrap_or(&[])).into_owned()
}

fn is_placeholder(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    if PLACEHOLDER_WORDS.iter().any(|word| lower.contains(word)) {
        return true;
    }
    let mut distinct: Vec<char> = Vec::new();
    for ch in lower.chars() {
        if !distinct.contains(&ch) {
            distinct.push(ch);
            if distinct.len() > 4 {
                return false;
            }
        }
    }
    true
}

fn token_finding(
    data: &[u8],
    start: usize,
    end: usize,
    code: &'static str,
    what: &str,
    report: &mut Report<'_>,
    findings: &mut Vec<Finding>,
) {
    let token = token_text(data, start, end);
    if is_placeholder(&token) {
        report(findings, "secret.example", Class::Info, start, format!("{what}-shaped placeholder `{}`", mask(&token)));
    } else {
        report(
            findings,
            code,
            Class::Block,
            start,
            format!("{what} (`{}`) is in the archive; revoke it first, it is already stored", mask(&token)),
        );
    }
}

/// The first characters of a token, so a report does not repeat the secret.
fn mask(token: &str) -> String {
    let head: String = token.chars().take(6).collect();
    format!("{head}...")
}

fn aws_key(data: &[u8], at: usize) -> Option<usize> {
    if !(starts_with_at(data, at, b"AKIA") || starts_with_at(data, at, b"ASIA")) {
        return None;
    }
    let end = run_end(data, at + 4, |byte| byte.is_ascii_uppercase() || byte.is_ascii_digit());
    (end == at + 20).then_some(end)
}

/// `false` when the budget is spent: the caller stops reading the file.
fn aws(
    data: &[u8],
    start: usize,
    end: usize,
    budget: &mut usize,
    report: &mut Report<'_>,
    findings: &mut Vec<Finding>,
) -> bool {
    let key = token_text(data, start, end);
    if is_placeholder(&key) {
        report(
            findings,
            "secret.example",
            Class::Info,
            start,
            "an AWS access key id that is a documented example".to_owned(),
        );
        return true;
    }
    let from = start.saturating_sub(400);
    let to = (end + 400).min(data.len());
    let window = data.get(from..to).unwrap_or(&[]);
    if window.len() > *budget {
        report(
            findings,
            "secret.aws",
            Class::Review,
            start,
            format!("an AWS access key id (`{}`) is in the archive", mask(&key)),
        );
        return false;
    }
    *budget -= window.len();
    let paired = secret_like_run(window, start - from, end - from);
    if paired {
        report(
            findings,
            "secret.aws",
            Class::Block,
            start,
            format!("an AWS access key id (`{}`) with its secret key is in the archive; revoke it first", mask(&key)),
        );
    } else {
        report(
            findings,
            "secret.aws",
            Class::Review,
            start,
            format!("an AWS access key id (`{}`) is in the archive", mask(&key)),
        );
    }
    true
}

/// A 40 character base64 looking run, other than the key id itself, with letters and digits.
fn secret_like_run(window: &[u8], skip_start: usize, skip_end: usize) -> bool {
    let mut index = 0;
    while index < window.len() {
        let end = run_end(window, index, |byte| byte.is_ascii_alphanumeric() || byte == b'/' || byte == b'+');
        if end == index {
            index += 1;
            continue;
        }
        let run = window.get(index..end).unwrap_or(&[]);
        let overlaps = index < skip_end && end > skip_start;
        if run.len() == 40
            && !overlaps
            && run.iter().any(u8::is_ascii_digit)
            && run.iter().any(u8::is_ascii_lowercase)
            && run.iter().any(u8::is_ascii_uppercase)
            && !is_placeholder(&String::from_utf8_lossy(run))
        {
            return true;
        }
        index = end;
    }
    false
}

fn google_key(data: &[u8], at: usize) -> Option<usize> {
    if !starts_with_at(data, at, b"AIza") {
        return None;
    }
    let end = run_end(data, at + 4, |byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    (end == at + 39).then_some(end)
}

fn github_token(data: &[u8], at: usize) -> Option<usize> {
    if starts_with_at(data, at, b"github_pat_") {
        let end = run_end(data, at + 11, |byte| byte.is_ascii_alphanumeric() || byte == b'_');
        return (end - at - 11 >= 22).then_some(end);
    }
    let kind = data.get(at + 2).copied()?;
    if !starts_with_at(data, at, b"gh")
        || !matches!(kind, b'p' | b'o' | b'u' | b's' | b'r')
        || data.get(at + 3) != Some(&b'_')
    {
        return None;
    }
    let end = run_end(data, at + 4, |byte| byte.is_ascii_alphanumeric());
    (end - at - 4 == 36).then_some(end)
}

fn slack_token(data: &[u8], at: usize) -> Option<usize> {
    let user_token = starts_with_at(data, at, b"xox")
        && data.get(at + 3).is_some_and(|byte| matches!(byte, b'a' | b'b' | b'p' | b'o' | b'r' | b's'))
        && data.get(at + 4) == Some(&b'-');
    if !(starts_with_at(data, at, b"xapp-") || user_token) {
        return None;
    }
    let prefix_len = 5;
    let end = run_end(data, at + prefix_len, |byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if end - at - prefix_len < 10 {
        return None;
    }
    // A real user, bot or workspace token starts with the numeric id of the workspace.
    let first_segment = data.get(at + prefix_len..end).unwrap_or(&[]).split(|byte| *byte == b'-').next().unwrap_or(&[]);
    let numeric = first_segment.len() >= 9 && first_segment.iter().all(u8::is_ascii_digit);
    (numeric || starts_with_at(data, at, b"xapp-")).then_some(end)
}

fn slack_webhook(data: &[u8], at: usize) -> Option<usize> {
    const PREFIX: &[u8] = b"hooks.slack.com/services/";
    let start = if starts_with_at(data, at, PREFIX) { at } else { return None };
    let after = start + PREFIX.len();
    let end = run_end(data, after, |byte| byte.is_ascii_alphanumeric() || byte == b'/');
    let body = data.get(after..end).unwrap_or(&[]);
    let parts: Vec<&[u8]> = body.split(|byte| *byte == b'/').collect();
    let shaped = parts.len() == 3
        && parts.first().is_some_and(|part| part.first() == Some(&b'T'))
        && parts.get(1).is_some_and(|part| part.first() == Some(&b'B'))
        && parts.get(2).is_some_and(|part| part.len() >= 20);
    shaped.then_some(end)
}

fn stripe_key(data: &[u8], at: usize) -> Option<usize> {
    if !(starts_with_at(data, at, b"sk_live_") || starts_with_at(data, at, b"rk_live_")) {
        return None;
    }
    let end = run_end(data, at + 8, |byte| byte.is_ascii_alphanumeric());
    (end - at - 8 >= 24).then_some(end)
}

fn llm_key(data: &[u8], at: usize) -> Option<(usize, &'static str, &'static str)> {
    if !starts_with_at(data, at, b"sk-") {
        return None;
    }
    let anthropic = starts_with_at(data, at, b"sk-ant-");
    let from = at + if anthropic { 7 } else { 3 };
    let end = run_end(data, from, |byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    if end - from < 40 {
        return None;
    }
    Some(if anthropic {
        (end, "secret.anthropic", "an Anthropic API key")
    } else {
        (end, "secret.openai", "an OpenAI style API key")
    })
}

fn npm_token(data: &[u8], at: usize) -> Option<usize> {
    if !starts_with_at(data, at, b"npm_") {
        return None;
    }
    let end = run_end(data, at + 4, |byte| byte.is_ascii_alphanumeric());
    (end - at - 4 == 36).then_some(end)
}

/// `-----BEGIN ... PRIVATE KEY-----` followed by a base64 body. A header in documentation or in a parser is
/// `info`.
fn private_key(data: &[u8], at: usize, report: &mut Report<'_>, findings: &mut Vec<Finding>) -> Option<usize> {
    const BEGIN: &[u8] = b"-----BEGIN ";
    if !starts_with_at(data, at, BEGIN) {
        return None;
    }
    let label_end = run_end(data, at + BEGIN.len(), |byte| byte.is_ascii_uppercase() || byte == b' ');
    let label = data.get(at + BEGIN.len()..label_end).unwrap_or(&[]);
    if !label.ends_with(b"PRIVATE KEY") || !starts_with_at(data, label_end, b"-----") {
        return None;
    }
    let body_start = label_end + 5;
    let mut body_len = 0;
    let mut index = body_start;
    while let Some(&byte) = data.get(index) {
        if byte == b'-' {
            break;
        }
        if byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/' || byte == b'=' {
            body_len += 1;
        } else if !(byte == b'\n' || byte == b'\r' || byte == b' ' || byte == b'\\' || byte == b'n') {
            break;
        }
        index += 1;
        if body_len > 4096 {
            break;
        }
    }
    if body_len >= 64 {
        report(
            findings,
            "secret.private_key",
            Class::Block,
            at,
            "a private key is in the archive; revoke it first, it is already stored".to_owned(),
        );
    } else {
        report(findings, "secret.example", Class::Info, at, "a private key header without a key body".to_owned());
    }
    Some(index.max(at + 1))
}

/// A quoted random looking value on a line that names a secret.
fn generic(path: &str, data: &[u8], taken: &[u32], findings: &mut Vec<Finding>) {
    const NAMES: [&str; 8] = ["secret", "token", "password", "passwd", "api_key", "apikey", "api-key", "private_key"];
    let mut reported = 0;
    for (number, line) in data.split(|byte| *byte == b'\n').enumerate() {
        let line_number = u32::try_from(number + 1).unwrap_or(u32::MAX);
        if line.len() > MAX_GENERIC_LINE || line.len() < 30 || taken.contains(&line_number) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(line) else { continue };
        let lower = text.to_ascii_lowercase();
        if !NAMES.iter().any(|name| lower.contains(name)) || lower.contains("process.env") || lower.contains("${") {
            continue;
        }
        for value in assigned_values(text) {
            if (24..=200).contains(&value.len())
                && !value.starts_with(['.', '/'])
                && !(value.contains('.') && value.contains('/'))
                && ![".mjs", ".js", ".cjs", ".json", ".ts"].iter().any(|ext| value.ends_with(ext))
                && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"/+_=.-".contains(&byte))
                && entropy(value.as_bytes()) >= 4.0
                && !is_placeholder(value)
            {
                findings.push(
                    Finding::new(
                        "secret.generic",
                        Class::Review,
                        format!("a random looking value (`{}`) is assigned to a name that says secret", mask(value)),
                    )
                    .at(path, u32::try_from(number + 1).ok()),
                );
                reported += 1;
                break;
            }
        }
        if reported >= MAX_PER_CODE_AND_FILE {
            return;
        }
    }
}

/// The quoted values that follow `=` or `:` (an assignment or a property), not those of an import or a call.
fn assigned_values(line: &str) -> Vec<&str> {
    let mut values = Vec::new();
    let bytes = line.as_bytes();
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'"' || byte == b'\'' {
            let rest = line.get(index + 1..).unwrap_or("");
            let before = bytes.get(..index).unwrap_or(&[]).iter().rev().find(|prev| **prev != b' ');
            if let Some(close) = rest.find(char::from(byte)) {
                if matches!(before, Some(b'=' | b':'))
                    && let Some(value) = rest.get(..close)
                {
                    values.push(value);
                }
                index += close + 2;
                continue;
            }
        }
        index += 1;
    }
    values
}

/// Shannon entropy in bits per byte.
pub(crate) fn entropy(bytes: &[u8]) -> f64 {
    if bytes.is_empty() {
        return 0.0;
    }
    let mut counts = [0_u32; 256];
    for byte in bytes {
        if let Some(count) = counts.get_mut(usize::from(*byte)) {
            *count += 1;
        }
    }
    let total = bytes.len() as f64;
    counts
        .iter()
        .filter(|count| **count > 0)
        .map(|count| {
            let p = f64::from(*count) / total;
            -p * p.log2()
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_text(text: &str) -> Vec<(String, Class)> {
        let mut findings = Vec::new();
        scan("f.js", text.as_bytes(), &mut findings);
        findings.into_iter().map(|finding| (finding.code, finding.class)).collect()
    }

    #[test]
    fn a_github_token_blocks_and_its_report_hides_most_of_it() {
        let token = format!("{}{}", "ghp", "_aB3dE6gH9jK2mN5pQ8sT1vW4yZ7bC0eF3hJ6");
        let mut findings = Vec::new();
        scan("f.js", format!("const t = '{token}';").as_bytes(), &mut findings);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings.first().map(|f| f.class), Some(Class::Block));
        assert!(!findings.iter().any(|finding| finding.message.contains(&token)));
    }

    #[test]
    fn the_documented_aws_example_key_is_only_info() {
        assert_eq!(
            scan_text(&format!("key = '{}{}'", "AKIA", "IOSFODNN7EXAMPLE")),
            [("secret.example".to_owned(), Class::Info)]
        );
    }

    #[test]
    fn an_aws_key_with_its_secret_blocks_and_alone_needs_review() {
        let key = concat!("AKIA", "Q3EXZ7RT5WKPD2NM");
        let secret = concat!("wJalrXUtnFEMI7K7", "MDENGbPxRfiCYq8d3Hs9aVtZ");
        assert_eq!(secret.len(), 40);
        assert_eq!(
            scan_text(&format!("{{ id: '{key}', secret: '{secret}' }}")),
            [("secret.aws".to_owned(), Class::Block)]
        );
        assert_eq!(scan_text(&format!("id = '{key}'")), [("secret.aws".to_owned(), Class::Review)]);
    }

    #[test]
    fn a_private_key_needs_a_body_to_block() {
        let body = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7VJTUt9Us8cKj";
        let (begin, end) = (concat!("-----BEGIN ", "PRIVATE KEY-----"), concat!("-----END ", "PRIVATE KEY-----"));
        let text = format!("{begin}\n{body}\n{body}\n{end}");
        assert_eq!(scan_text(&text), [("secret.private_key".to_owned(), Class::Block)]);
        assert_eq!(
            scan_text(&format!("const header = '{}';", concat!("-----BEGIN ", "PRIVATE KEY-----"))),
            [("secret.example".to_owned(), Class::Info)]
        );
    }

    #[test]
    fn placeholders_and_short_values_do_not_hold_anything_back() {
        assert!(scan_text("const key = 'sk-xxxxxxxx';").is_empty());
        assert!(scan_text("const token = process.env.API_TOKEN_VALUE_FROM_THE_HOST;").is_empty());
    }

    #[test]
    fn a_random_value_assigned_to_a_secret_name_is_review() {
        let text = "const apiSecret = 'k8Jf92LmQp0xZr41TuVw7YbNc3Ed5HgA';";
        assert_eq!(scan_text(text), [("secret.generic".to_owned(), Class::Review)]);
    }
}
