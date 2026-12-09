//! Small helpers shared by the graphrt crates: hex, constant time comparison,
//! `Retry-After` parsing, text made safe to print to a terminal, and (behind features)
//! HMAC-SHA256 and the `reqwest` client factory.
//!
//! The crate depends on no other graphrt crate, so any layer may use it.

pub mod ct;
pub mod hex;
pub mod retry;
pub mod secret_refs;
pub mod terminal_text;

#[cfg(feature = "hmac")]
pub mod api_keys;
#[cfg(feature = "hmac")]
pub mod digest;

#[cfg(feature = "sigv4")]
pub mod sigv4;

#[cfg(feature = "http")]
pub mod client;

pub use ct::constant_time_eq;
pub use hex::{from_hex, to_hex};
pub use retry::parse_retry_after;

#[cfg(feature = "hmac")]
pub use self::digest::{hmac_sha256, sha256_hex};
