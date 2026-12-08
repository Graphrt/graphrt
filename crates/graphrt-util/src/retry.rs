//! The `Retry-After` response header.

use std::time::Duration;

/// Parses a `Retry-After` value given in whole seconds. The HTTP-date form is
/// not used by the APIs graphrt talks to and yields `None`, as do fractions,
/// signs and anything else that is not an unsigned integer.
#[must_use]
pub fn parse_retry_after(value: &str) -> Option<Duration> {
    value.trim().parse::<u64>().ok().map(Duration::from_secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_seconds_with_surrounding_space() {
        assert_eq!(parse_retry_after("3"), Some(Duration::from_secs(3)));
        assert_eq!(parse_retry_after(" 120 "), Some(Duration::from_secs(120)));
        assert_eq!(parse_retry_after("0"), Some(Duration::ZERO));
    }

    #[test]
    fn dates_fractions_and_garbage_are_ignored() {
        assert_eq!(parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT"), None);
        assert_eq!(parse_retry_after("1.5"), None);
        assert_eq!(parse_retry_after("-1"), None);
        assert_eq!(parse_retry_after("+1x"), None);
        assert_eq!(parse_retry_after(""), None);
    }

    #[test]
    fn huge_values_do_not_overflow() {
        assert_eq!(parse_retry_after("18446744073709551615"), Some(Duration::from_secs(u64::MAX)));
        assert_eq!(parse_retry_after("18446744073709551616"), None);
    }
}
