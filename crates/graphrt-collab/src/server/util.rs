//! Small helpers of the server: randomness, hashes, time and files only the
//! server's user can read.

use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::{SecureRandom as _, SystemRandom};

use super::error::{ServerError, ServerResult};

pub(crate) const MS_PER_MINUTE: u64 = 60 * 1000;
pub(crate) const MS_PER_DAY: u64 = 24 * 60 * MS_PER_MINUTE;

/// Current Unix time in milliseconds.
pub(crate) fn now_ms() -> u64 {
    graphrt_core::store::now_ms()
}

/// `N` random bytes from the operating system.
///
/// @throws ServerError::Internal - When the system has no randomness to give.
pub(crate) fn random_bytes<const N: usize>() -> ServerResult<[u8; N]> {
    let mut bytes = [0u8; N];
    SystemRandom::new().fill(&mut bytes).map_err(|_| ServerError::Internal("no system randomness".into()))?;
    Ok(bytes)
}

/// 256 random bits as base64url: a secret token.
pub(crate) fn random_token() -> ServerResult<String> {
    Ok(b64url(&random_bytes::<32>()?))
}

/// A random id with a prefix, e.g. `ws_` + 96 bits as base64url.
pub(crate) fn random_id(prefix: &str) -> ServerResult<String> {
    // base64url may start with `-` or `_`: hex keeps ids plain in paths and logs.
    Ok(format!("{prefix}{}", hex(&random_bytes::<12>()?)))
}

pub(crate) fn b64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn b64url_decode(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

/// Hex SHA-256 of `bytes`: how tokens and codes are kept at rest.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}

pub(crate) use graphrt_util::{constant_time_eq, to_hex as hex};

/// Whether `id` looks like an id this server made (`prefix` + 24 hex digits),
/// checked before it becomes part of a path.
pub(crate) fn is_id(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix).is_some_and(|rest| rest.len() == 24 && rest.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Write `bytes` to `path` through a temporary file and a rename, owner only.
///
/// @throws ServerError::Io - When the file cannot be written.
pub(crate) fn replace_file(path: &Path, bytes: &[u8]) -> ServerResult<()> {
    use std::io::Write as _;
    // Unique per call: two writers of the same file (threads of this process) never share it.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}.{n}.tmp", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        let mut file = graphrt_core::private_fs::create_file(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if let Err(error) = result {
        let _cleanup = std::fs::remove_file(&tmp);
        return Err(ServerError::Io(format!("cannot write {}: {error}", path.display())));
    }
    Ok(())
}

/// The version of the layout of the server's data directory (`data_dir/format`).
///
/// Directories of 0.18 and older have no `format` file and are format 1.
pub const DATA_FORMAT: u32 = 1;

const FORMAT_FILE: &str = "format";

/// Refuses a data directory of a newer format, and writes the format file into one that has none.
///
/// @throws ServerError::Config - On a newer format or a `format` file that holds no number.
/// @throws ServerError::Io - When the file cannot be read or written.
pub(crate) fn check_data_format(data_dir: &Path) -> ServerResult<()> {
    let path = data_dir.join(FORMAT_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => match text.trim().parse::<u32>() {
            Ok(found) if found <= DATA_FORMAT => Ok(()),
            Ok(found) => Err(ServerError::Config(format!(
                "{} is format {found}, this graphrt reads up to {DATA_FORMAT}: upgrade graphrt to open it",
                data_dir.display()
            ))),
            Err(_) => {
                Err(ServerError::Config(format!("{} holds `{}`, not a format number", path.display(), text.trim())))
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            replace_file(&path, format!("{DATA_FORMAT}\n").as_bytes())
        }
        Err(error) => Err(ServerError::Io(format!("cannot read {}: {error}", path.display()))),
    }
}

/// Create `dir` (owner only) when it is missing.
///
/// @throws ServerError::Io - When it cannot be created.
pub(crate) fn ensure_dir(dir: &Path) -> ServerResult<()> {
    graphrt_core::private_fs::create_dir_all(dir)
        .map_err(|error| ServerError::Io(format!("cannot create {}: {error}", dir.display())))
}

/// Read a JSON file, `None` when it does not exist.
///
/// @throws ServerError::Io - When it exists but cannot be read or parsed.
pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> ServerResult<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| ServerError::Io(format!("{} is not valid: {error}", path.display()))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ServerError::Io(format!("cannot read {}: {error}", path.display()))),
    }
}

/// Write `value` as pretty JSON through [`replace_file`].
///
/// @throws ServerError::Io - When it cannot be written.
pub(crate) fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> ServerResult<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|error| ServerError::Internal(error.to_string()))?;
    replace_file(path, &bytes)
}

/// The fixed word in the log line of a failed audit write. Log shipping alarms on
/// it (the hosted server's CloudWatch metric filter), so keep it unchanged.
pub(crate) const AUDIT_WRITE_FAILED: &str = "collab_audit_write_failed";

/// The log line of a failed audit write: the marker, which log (`server` or
/// `workspace <id>`) and the error. What the event records has happened already,
/// so the caller logs and goes on.
pub(crate) fn audit_write_failed_line(log: &str, error: &dyn std::fmt::Display) -> String {
    format!("error: collab: {AUDIT_WRITE_FAILED} ({log}): cannot write the audit log: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_audit_write_carries_the_marker() {
        let line = audit_write_failed_line("workspace ws_0123", &"disk full");
        assert_eq!(
            line,
            "error: collab: collab_audit_write_failed (workspace ws_0123): cannot write the audit log: disk full"
        );
        assert!(line.contains(AUDIT_WRITE_FAILED));
    }

    #[test]
    fn ids_and_tokens() {
        let id = random_id("ws_").unwrap();
        assert!(is_id(&id, "ws_"));
        assert!(!is_id(&id, "pr_"));
        assert!(!is_id("ws_../../etc", "ws_"));
        assert_ne!(random_token().unwrap(), random_token().unwrap());
        assert_eq!(random_token().unwrap().len(), 43);
    }

    #[test]
    fn hashes_and_comparisons() {
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert!(constant_time_eq(b"same", b"same"));
        assert!(!constant_time_eq(b"same", b"diff"));
        assert!(!constant_time_eq(b"short", b"longer"));
        assert_eq!(b64url_decode(&b64url(b"\x00\xff")).unwrap(), b"\x00\xff");
    }
}
