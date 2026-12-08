//! Hex encoding and decoding.

const DIGITS: &[u8; 16] = b"0123456789abcdef";

/// Lower case hex of `bytes`.
#[must_use]
pub fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        for nibble in [byte >> 4, byte & 0x0f] {
            out.push(char::from(DIGITS.get(usize::from(nibble)).copied().unwrap_or(b'0')));
        }
    }
    out
}

/// The bytes a hex string names. Either case is accepted, and `None` on an odd
/// length or a character that is not a hex digit.
#[must_use]
pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let digit = |byte: u8| char::from(byte).to_digit(16).and_then(|value| u8::try_from(value).ok());
    text.as_bytes()
        .chunks(2)
        .map(|pair| match pair {
            [high, low] => Some((digit(*high)? << 4) | digit(*low)?),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_lower_case() {
        assert_eq!(to_hex(&[]), "");
        assert_eq!(to_hex(&[0x00, 0xab, 0xff, 0x7a]), "00abff7a");
    }

    #[test]
    fn round_trips_every_byte() {
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(from_hex(&to_hex(&all)), Some(all));
    }

    #[test]
    fn decodes_either_case() {
        assert_eq!(from_hex("00ff7A"), Some(vec![0x00, 0xff, 0x7a]));
        assert_eq!(from_hex("00FF7A"), Some(vec![0x00, 0xff, 0x7a]));
        assert_eq!(from_hex(""), Some(Vec::new()));
    }

    #[test]
    fn rejects_odd_length_and_non_hex() {
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
        assert_eq!(from_hex("0g"), None);
        assert_eq!(from_hex("é1"), None);
    }
}
