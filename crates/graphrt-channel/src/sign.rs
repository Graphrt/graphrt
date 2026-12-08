//! The checks of a webhook endpoint: comparing secrets in constant time and,
//! for WhatsApp and Slack, the HMAC-SHA256 signature of the raw body. The
//! helpers live in `graphrt-util`.

pub use graphrt_util::{constant_time_eq, from_hex, to_hex};

/// HMAC-SHA256 (RFC 2104) of `message` under `key`.
#[cfg(any(feature = "whatsapp", feature = "slack"))]
#[must_use]
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    graphrt_util::hmac_sha256(key, &[message])
}
