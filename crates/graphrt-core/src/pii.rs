//! A small local detector of personal data, for the `pii_guard` of the `llm` node.
//!
//! The text a model is about to receive is checked by shape, with no model and no network:
//! email addresses, phone numbers (international and Indonesian), NIK (16 digits with a valid
//! province, day and month), NPWP, payment card numbers (Luhn) and bank account numbers that
//! follow a keyword (`rekening`, `account`, ...).
//!
//! The detector is the baseline that cannot be forgotten, so it lives in the runtime. The
//! `pii-mask` plugin is the richer tool (names and words from a config file, masking with
//! tokens and restoring them); the two agree on the shapes but share no code, because a plugin
//! is a separate install unit. A masked token such as `[EMAIL_1]` is never personal data.
//!
//! A [`Report`] says the type, the count and the place of what was found. It never holds,
//! prints or serializes a value: [`Finding`] has no text, only a type and a position.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::sync::OnceLock;

use regex::Regex;
use serde::Deserialize;

use crate::text_check::{EMAIL, PHONE};

/// Error kind of a node stopped by the guard (the same kind the `pii-mask` plugin uses).
pub const DETECTED: &str = "pii_detected";

/// What a guard does when it finds personal data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// No check (the default).
    #[default]
    Off,
    /// The node runs, and says in its warnings what was found.
    Warn,
    /// The node fails with [`DETECTED`] before anything is sent.
    Block,
}

impl Mode {
    /// Whether the guard checks anything.
    pub fn is_on(self) -> bool {
        self != Self::Off
    }
}

/// A kind of personal data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Email,
    Phone,
    Nik,
    Npwp,
    Card,
    Account,
}

impl Kind {
    /// The name used in messages.
    pub fn name(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Phone => "phone",
            Self::Nik => "nik",
            Self::Npwp => "npwp",
            Self::Card => "card",
            Self::Account => "account",
        }
    }
}

/// Where in a text something was found (never what).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Finding {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
}

struct Detectors {
    token: Regex,
    email: Regex,
    phone: Regex,
    local_phone: Regex,
    digits: Regex,
    npwp: Regex,
    npwp_keyword: Regex,
    account: Regex,
}

fn detectors() -> Option<&'static Detectors> {
    static DETECTORS: OnceLock<Option<Detectors>> = OnceLock::new();
    DETECTORS
        .get_or_init(|| {
            Some(Detectors {
                token: Regex::new(r"\[[A-Z][A-Z0-9_]*_[0-9]+\]").ok()?,
                email: Regex::new(EMAIL).ok()?,
                phone: Regex::new(PHONE).ok()?,
                local_phone: Regex::new(r"(?:\b0|\b62[ .\-]?)8[0-9]{1,2}(?:[ .\-]?[0-9]){7,10}\b").ok()?,
                digits: Regex::new(r"[0-9](?:[ \-]?[0-9]){12,18}").ok()?,
                npwp: Regex::new(r"\b[0-9]{2}\.[0-9]{3}\.[0-9]{3}\.[0-9]-[0-9]{3}\.[0-9]{3}\b").ok()?,
                npwp_keyword: Regex::new(r"(?i)npwp\W{0,4}([0-9]{15,16})\b").ok()?,
                account: Regex::new(
                    r"(?i)\b(?:rekening|no\.?\s?rek(?:ening)?|norek|account(?:\s+(?:number|no\.?))?|acct|a/c|iban)\b[^0-9\n]{0,12}([0-9](?:[ \-]?[0-9]){7,17})",
                )
                .ok()?,
            })
        })
        .as_ref()
}

fn overlaps(taken: &[Finding], start: usize, end: usize) -> bool {
    taken.iter().any(|found| start < found.end && found.start < end)
}

fn digits_of(text: &str) -> Vec<u32> {
    text.chars().filter_map(|c| c.to_digit(10)).collect()
}

fn luhn(digits: &[u32]) -> bool {
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(at, digit)| {
            if at % 2 == 1 {
                let doubled = digit * 2;
                if doubled > 9 { doubled - 9 } else { doubled }
            } else {
                *digit
            }
        })
        .sum();
    sum.rem_euclid(10) == 0
}

/// A NIK: province 11 to 94, a day of 1 to 31 (women add 40) and a month of 1 to 12.
fn is_nik(digits: &[u32]) -> bool {
    let at = |from: usize| digits.get(from).copied().unwrap_or(0) * 10 + digits.get(from + 1).copied().unwrap_or(0);
    digits.len() == 16 && (11..=94).contains(&at(0)) && matches!(at(6), 1..=31 | 41..=71) && matches!(at(8), 1..=12)
}

/// A run of digits inside a decimal number (`0.08960000000000001`, a float with its rounding
/// noise): a digit and a dot just before it or a dot and a digit just after it. A card number is
/// never written as the fraction of a decimal, and one in ten such fractions passes the Luhn check.
fn is_decimal_part(text: &str, start: usize, end: usize) -> bool {
    let bytes = text.as_bytes();
    let before =
        start >= 2 && bytes.get(start - 1) == Some(&b'.') && bytes.get(start - 2).is_some_and(u8::is_ascii_digit);
    let after = bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit);
    before || after
}

/// Whether a number of that length can be a payment card: the first digit (its major industry
/// identifier) is 2 to 6 (Mastercard 2 and 5, American Express, JCB and Diners 3, Visa 4,
/// Discover, UnionPay and RuPay 6), and the short lengths belong to one network each: 13 digits to
/// old Visa cards, 14 to Diners and 15 to American Express. Order and invoice numbers of 16 to 18
/// digits often start with 1, and an Indonesian mobile number written `628...` has 11 to 14
/// digits; one in ten of either passes the Luhn check, and no card network issues it.
fn issued_by_a_card_network(digits: &[u32]) -> bool {
    matches!((digits.len(), digits.first()), (13, Some(4)) | (14 | 15, Some(3)) | (16..=19, Some(2..=6)))
}

fn all_same(digits: &[u32]) -> bool {
    digits.windows(2).all(|pair| pair.first() == pair.get(1))
}

/// Where personal data stands in `text`. Masked tokens (`[EMAIL_1]`) are not personal data.
pub fn scan(text: &str) -> Vec<Finding> {
    let Some(detectors) = detectors() else { return Vec::new() };
    // Tokens become blanks of the same length, so positions stay those of `text`.
    let mut blanked = text.to_owned();
    for token in detectors.token.find_iter(text) {
        blanked.replace_range(token.range(), &" ".repeat(token.len()));
    }
    let text = blanked.as_str();
    let mut found: Vec<Finding> = Vec::new();
    let add = |kind: Kind, start: usize, end: usize, found: &mut Vec<Finding>| {
        if !overlaps(found, start, end) {
            found.push(Finding { kind, start, end });
        }
    };
    for hit in detectors.npwp.find_iter(text) {
        add(Kind::Npwp, hit.start(), hit.end(), &mut found);
    }
    for caps in detectors.npwp_keyword.captures_iter(text) {
        if let Some(hit) = caps.get(1) {
            add(Kind::Npwp, hit.start(), hit.end(), &mut found);
        }
    }
    for caps in detectors.account.captures_iter(text) {
        if let Some(hit) = caps.get(1) {
            add(Kind::Account, hit.start(), hit.end(), &mut found);
        }
    }
    for hit in detectors.digits.find_iter(text) {
        let digits = digits_of(hit.as_str());
        if (13..=19).contains(&digits.len()) && !all_same(&digits) && !is_decimal_part(text, hit.start(), hit.end()) {
            // A number both shapes fit (a Visa, a Mastercard or a Discover number whose digits
            // also read as a province, a date and a month) is a card when it passes the Luhn
            // check: one NIK in ten does too, and is then reported as a card, still found.
            let card = luhn(&digits) && digits.len() == 16 && matches!(digits.first(), Some(4..=6));
            if card {
                add(Kind::Card, hit.start(), hit.end(), &mut found);
            } else if is_nik(&digits) {
                add(Kind::Nik, hit.start(), hit.end(), &mut found);
            } else if luhn(&digits) && issued_by_a_card_network(&digits) {
                add(Kind::Card, hit.start(), hit.end(), &mut found);
            }
        }
    }
    for hit in detectors.email.find_iter(text) {
        add(Kind::Email, hit.start(), hit.end(), &mut found);
    }
    for hit in detectors.phone.find_iter(text).chain(detectors.local_phone.find_iter(text)) {
        add(Kind::Phone, hit.start(), hit.end(), &mut found);
    }
    found.sort_by_key(|finding| finding.start);
    found
}

/// What a check found, by place and type. It holds counts only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// `(place, kind)` to count, in the order places were added.
    entries: BTreeMap<(usize, Kind), usize>,
    places: Vec<String>,
}

impl Report {
    pub fn new() -> Self {
        Self::default()
    }

    /// Checks `text`, standing at `place` (`message 2 (user)`), and keeps the counts.
    pub fn check(&mut self, place: &str, text: &str) {
        let findings = scan(text);
        if findings.is_empty() {
            return;
        }
        let index = match self.places.iter().position(|known| known == place) {
            Some(index) => index,
            None => {
                self.places.push(place.to_owned());
                self.places.len() - 1
            }
        };
        for finding in findings {
            *self.entries.entry((index, finding.kind)).or_insert(0) += 1;
        }
    }

    /// Nothing was found.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// How many values were found.
    pub fn total(&self) -> usize {
        self.entries.values().sum()
    }

    /// Counts by type.
    pub fn counts(&self) -> BTreeMap<Kind, usize> {
        let mut counts = BTreeMap::new();
        for ((_, kind), count) in &self.entries {
            *counts.entry(*kind).or_insert(0) += count;
        }
        counts
    }

    /// `{type: count}` for an event or an output.
    pub fn counts_json(&self) -> serde_json::Value {
        serde_json::Value::Object(
            self.counts().into_iter().map(|(kind, count)| (kind.name().to_owned(), count.into())).collect(),
        )
    }
}

impl fmt::Display for Report {
    /// `3 values: 2 email (message 1, user), 1 nik (message 3, user)`. No value.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts = String::new();
        for ((index, kind), count) in &self.entries {
            if !parts.is_empty() {
                parts.push_str(", ");
            }
            let place = self.places.get(*index).map_or("", String::as_str);
            let _ = write!(parts, "{count} {} ({place})", kind.name());
        }
        write!(f, "{} personal value(s): {parts}", self.total())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<Kind> {
        scan(text).into_iter().map(|finding| finding.kind).collect()
    }

    // Invented values only.
    const NIK: &str = "3273014505900002";
    const CARD: &str = "4111 1111 1111 1111";

    #[test]
    fn each_shape_is_found() {
        assert_eq!(kinds("write to budi.santoso@example.com now"), [Kind::Email]);
        assert_eq!(kinds("call +62 812-3456-7890"), [Kind::Phone]);
        assert_eq!(kinds("call 0812-3456-7890 or 081234567890"), [Kind::Phone, Kind::Phone]);
        assert_eq!(kinds(&format!("NIK {NIK}")), [Kind::Nik]);
        assert_eq!(kinds("NPWP 09.254.294.3-407.000"), [Kind::Npwp]);
        assert_eq!(kinds("npwp: 092542943407000"), [Kind::Npwp]);
        assert_eq!(kinds(&format!("pay with {CARD}")), [Kind::Card]);
        assert_eq!(kinds("no rekening 1234567890123"), [Kind::Account]);
    }

    #[test]
    fn plain_numbers_and_masked_tokens_are_not_personal_data() {
        assert!(scan("Revenue was 245,500,000 in 2026, up 13.2%").is_empty());
        assert!(scan("order 12345678 shipped").is_empty());
        assert!(scan("Contact [EMAIL_1] or [PHONE_2], NIK [NIK_3], card [CARD_10]").is_empty());
        assert!(scan("1111 1111 1111 1111 is not a card").is_empty());
        // 16 digits that fail both the NIK layout and the Luhn check.
        assert!(scan("1234567890123456").is_empty());
    }

    #[test]
    fn a_decimal_number_with_float_noise_is_not_a_card() {
        // 08960000000000001 passes the Luhn check; a float prints it as the fraction of 0.0896.
        assert!(scan("\"% CRM of All Traffic\": 0.08960000000000001, \"MoM\": 1").is_empty());
        assert!(scan("rate 0.08960000000000001").is_empty());
        assert!(scan("share 12.3456789012345678 of all").is_empty());
    }

    #[test]
    fn a_real_card_is_still_found_beside_decimals() {
        assert_eq!(kinds("rate 0.08960000000000001 and card 4111111111111111."), [Kind::Card]);
        assert_eq!(kinds("card: 4111 1111 1111 1111, total 0.5"), [Kind::Card]);
        assert_eq!(kinds("card.4111111111111111"), [Kind::Card]);
        assert_eq!(kinds("0.1, 4111-1111-1111-1111, 2.5"), [Kind::Card]);
    }

    #[test]
    fn a_report_names_type_count_and_place_but_never_the_value() {
        let mut report = Report::new();
        report.check("message 1 (system)", "no personal data here");
        report.check("message 2 (user)", &format!("a@b.example.com, c@d.example.com and {NIK}"));
        assert_eq!(report.total(), 3);
        assert_eq!(report.counts().get(&Kind::Email), Some(&2));
        let text = report.to_string();
        assert_eq!(text, "3 personal value(s): 2 email (message 2 (user)), 1 nik (message 2 (user))");
        for secret in ["a@b.example.com", NIK, "example.com"] {
            assert!(!text.contains(secret), "{text}");
            assert!(!report.counts_json().to_string().contains(secret));
        }
        assert!(format!("{report:?}").len() < 400 && !format!("{report:?}").contains(NIK));
    }

    #[test]
    fn an_order_number_that_passes_the_luhn_check_is_not_a_card() {
        // Invented order numbers of the shapes a shop exports (18 and 16 digits, starting with 1),
        // each passing the Luhn check.
        for order in ["100000000000000008", "1000000000000008"] {
            assert!(luhn(&digits_of(order)), "{order}");
            assert!(scan(&format!("order {order} shipped")).is_empty(), "{order}");
        }
        // The networks' own test numbers are still cards: Mastercard 2 series, Amex, JCB, Discover,
        // Diners, an old 13 digit Visa.
        for card in [
            "2223000048400011",
            "378282246310005",
            "3530111333300000",
            "6011111111111117",
            "30569309025904",
            "4222222222222",
        ] {
            assert_eq!(kinds(&format!("card {card}")), [Kind::Card], "{card}");
        }
    }

    #[test]
    fn an_indonesian_mobile_number_that_passes_the_luhn_check_is_a_phone() {
        // Invented, 13 and 14 digits, each passing the Luhn check.
        for phone in ["6281234567899", "62812345678901"] {
            assert!(luhn(&digits_of(phone)), "{phone}");
            assert_eq!(kinds(&format!("WA {phone}")), [Kind::Phone], "{phone}");
        }
    }

    #[test]
    fn a_nik_is_not_also_a_card_or_a_phone() {
        assert_eq!(kinds(NIK), [Kind::Nik]);
        assert_eq!(kinds("pay 4111111111111111"), [Kind::Card]);
    }
}
