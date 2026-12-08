//! Comparison of secrets.

/// Whether `a` equals `b`, without an early exit: the time depends on the
/// longer length only, never on where the two differ or on whether the
/// lengths differ, so a caller cannot learn a secret from how long a refusal
/// takes.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut difference = a.len() ^ b.len();
    for index in 0..a.len().max(b.len()) {
        let left = a.get(index).copied().unwrap_or(0);
        let right = b.get(index).copied().unwrap_or(0);
        difference |= usize::from(left ^ right);
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::constant_time_eq;

    #[test]
    fn equal_and_different_bytes() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(constant_time_eq(b"", b""));
        assert!(!constant_time_eq(b"secret", b"secreT"));
        assert!(!constant_time_eq(b"secret", b"zecret"));
    }

    #[test]
    fn different_lengths_are_never_equal() {
        assert!(!constant_time_eq(b"secret", b"secre"));
        assert!(!constant_time_eq(b"secre", b"secret"));
        assert!(!constant_time_eq(b"", b"x"));
        // A zero-padded shorter value must not match: the length is compared too.
        assert!(!constant_time_eq(b"a", b"a\0"));
        assert!(!constant_time_eq(b"a\0\0", b"a"));
    }
}
