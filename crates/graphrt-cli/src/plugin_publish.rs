//! `graphrt plugin publish`: submit a plugin version to the plugin marketplace (plugins.graphrt.com) for review.
//!
//! 1. Signs in with a graphrt collab account (collab.graphrt.com, in the browser, as Graphrt Desktop does). The
//!    sign in is kept in `~/.graphrt/marketplace-session.json` (owner-only) and refreshed next time.
//! 2. Packs the plugin folder: the files git tracks (every file when it is not in a git repository), without
//!    `node_modules` and dotfiles, under one top-level `<name>/` directory, as a deterministic `.tar.gz`.
//! 3. Asks the marketplace for a submission (claiming the publisher name with the first one), uploads the tarball
//!    to the presigned address (exact size and sha256) and completes it.
//!
//! Graphrt reviews every submitted version in a pull request of Graphrt/graphrt-plugins, then builds it again from
//! the reviewed source and signs it; the publisher signs nothing. `--status` lists the account's submissions. With the
//! `plugin-check` feature the packed archive is checked before the sign in (`plugin_publish_scan`) and `--status` shows
//! what the marketplace scan found.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use graphrt_collab::client::Api;
use graphrt_collab::client::LoopbackLogin;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::error::CliError;
use crate::terminal_text::{clean, clean_max};

/// Where publishers sign in.
pub const DEFAULT_COLLAB_URL: &str = "https://collab.graphrt.com";
const SESSION_FILE: &str = "marketplace-session.json";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_UPLOAD_BYTES: usize = 64 * 1024 * 1024;

/// What `graphrt plugin publish` was asked to do.
#[derive(Debug, Clone, Default)]
pub struct PublishRequest {
    /// The plugin folder (none with `--status` / `--sign-out`).
    pub dir: Option<PathBuf>,
    /// `--publisher`: the publisher slug.
    pub publisher: Option<String>,
    /// `--publisher-name`: the name people see, needed with a publisher's first submission.
    pub publisher_name: Option<String>,
    /// `--marketplace`, else `$GRAPHRT_MARKETPLACE`, else plugins.graphrt.com.
    pub marketplace: Option<String>,
    /// `--collab`, else collab.graphrt.com.
    pub collab: Option<String>,
    pub status: bool,
    pub sign_out: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Session {
    collab: String,
    refresh_token: String,
}

/// Runs `graphrt plugin publish`.
///
/// # Errors
/// Usage errors for a missing folder or publisher and an invalid plugin; failures for the sign in, the network and
/// what the marketplace refuses (its message is printed).
pub fn publish(request: &PublishRequest, out: &mut impl Write) -> Result<u8, CliError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| CliError::failed(format!("cannot start runtime: {error}")))?;
    runtime.block_on(publish_async(request, out))
}

async fn publish_async(request: &PublishRequest, out: &mut impl Write) -> Result<u8, CliError> {
    // ring stays the provider (a smaller binary than aws-lc-rs), though rustls
    // deprecates it for having no post-quantum key exchange.
    #[allow(deprecated)]
    let _provider = rustls::crypto::ring::default_provider().install_default();
    let collab = request.collab.clone().unwrap_or_else(|| DEFAULT_COLLAB_URL.to_owned());
    let marketplace = marketplace_url(request.marketplace.as_deref());
    let write_error = |error: std::io::Error| CliError::failed(error.to_string());
    if request.sign_out {
        if let Some(path) = session_path()
            && path.exists()
        {
            {
                std::fs::remove_file(&path).map_err(|error| {
                    CliError::failed(format!(
                        "cannot remove {}: {}",
                        crate::terminal_text::path(&path),
                        crate::terminal_text::message(&error)
                    ))
                })?;
            }
        }
        writeln!(out, "signed out of the plugin marketplace").map_err(write_error)?;
        return Ok(crate::error::EXIT_OK);
    }
    // Pack first: a plugin that cannot be packed needs no sign in. And the rules of the marketplace run on the very bytes
    // that would be uploaded: what it would reject is not sent (it scans the upload again, whatever this says).
    let packed = match (&request.dir, request.status) {
        (_, true) => None,
        (Some(dir), false) => {
            let packed = pack(dir)?;
            #[cfg(feature = "plugin-check")]
            crate::plugin_publish_scan::preflight(&packed.bytes, out)?;
            Some(packed)
        }
        (None, false) => {
            return Err(CliError::usage(
                "give the plugin folder, e.g. `graphrt plugin publish ./acme-crm --publisher acme`",
            ));
        }
    };
    let token = access_token(&collab, out).await?;
    let client = graphrt_util::client::ClientOptions::new()
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|error| CliError::failed(error.to_string()))?;
    if request.status {
        return print_status(&client, &marketplace, &token, out).await;
    }
    let Some(packed) = packed else { return Err(CliError::usage("nothing to publish")) };
    let publisher = request.publisher.clone().ok_or_else(|| {
        CliError::usage("name the publisher with `--publisher <slug>` (e.g. `acme`; claimed by your first submission)")
    })?;
    writeln!(
        out,
        "submitting {} {} ({} bytes, {} files) as publisher `{}`",
        clean(&packed.name),
        clean(&packed.version),
        packed.bytes.len(),
        packed.files,
        clean(&publisher)
    )
    .map_err(write_error)?;
    let mut body = json!({
        "publisher": publisher,
        "name": packed.name,
        "version": packed.version,
        "size_bytes": packed.bytes.len(),
        "sha256": graphrt_util::to_hex(&Sha256::digest(&packed.bytes)),
    });
    if let Some(name) = &request.publisher_name
        && let Some(object) = body.as_object_mut()
    {
        object.insert("publisher_name".to_owned(), json!(name));
    }
    let created = call(&client, "POST", &format!("{marketplace}/v1/publish/submissions"), &token, Some(&body)).await?;
    let id = submission_id(&created)?;
    let upload = created.get("upload").cloned().unwrap_or(Value::Null);
    send_upload(&client, &upload, &packed.bytes).await?;
    let queued =
        call(&client, "POST", &format!("{marketplace}/v1/publish/submissions/{id}/complete"), &token, Some(&json!({})))
            .await?;
    writeln!(
        out,
        "submitted: {id} is {}. Graphrt reviews it in a pull request of Graphrt/graphrt-plugins; follow it with `graphrt plugin publish --status`.",
        known_status(queued.get("status").and_then(Value::as_str).unwrap_or("queued"))
    )
    .map_err(write_error)?;
    Ok(crate::error::EXIT_OK)
}

/// The id of the new submission. It goes into the address of the next request, so it has to be an id and nothing else.
fn submission_id(created: &Value) -> Result<String, CliError> {
    let id = text(created, "/submission/id");
    if id.is_empty()
        || id.len() > 64
        || !id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(CliError::failed("the marketplace sent a submission id that is not an id"));
    }
    Ok(id.to_owned())
}

/// Uploads the archive to the presigned address the marketplace gave. The address is signed: an error that names it would
/// print the right to upload, so no error here carries it.
async fn send_upload(client: &reqwest::Client, upload: &Value, bytes: &[u8]) -> Result<(), CliError> {
    let url = upload
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| CliError::failed("the marketplace sent no upload address"))?;
    let mut put = client.put(url).body(bytes.to_vec());
    if let Some(headers) = upload.get("headers").and_then(Value::as_object) {
        for (name, value) in headers {
            if let Some(value) = value.as_str() {
                put = put.header(name.as_str(), value);
            }
        }
    }
    let uploaded = put
        .send()
        .await
        .map_err(|error| CliError::failed(format!("upload failed: {}", clean(&error.without_url().to_string()))))?;
    if !uploaded.status().is_success() {
        let status = uploaded.status();
        let text = uploaded.text().await.unwrap_or_default();
        return Err(CliError::failed(format!("upload failed ({status}): {}", clean(&text))));
    }
    Ok(())
}

fn marketplace_url(flag: Option<&str>) -> String {
    let value = flag
        .map(str::to_owned)
        .or_else(|| {
            std::env::var(crate::plugin_catalog::marketplace::MARKETPLACE_ENV)
                .ok()
                .filter(|value| !value.trim().is_empty() && value.trim() != "off")
        })
        .unwrap_or_else(|| graphrt_plugin::marketplace::DEFAULT_MARKETPLACE_URL.to_owned());
    value.trim().trim_end_matches('/').to_owned()
}

async fn call(
    client: &reqwest::Client,
    method: &str,
    url: &str,
    token: &str,
    body: Option<&Value>,
) -> Result<Value, CliError> {
    let mut request = match method {
        "POST" => client.post(url),
        _ => client.get(url),
    }
    .bearer_auth(token);
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request
        .send()
        .await
        .map_err(|error| CliError::failed(format!("{}: {}", clean(url), clean(&error.without_url().to_string()))))?;
    let status = response.status();
    let value: Value = response.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let message = clean_max(value.get("error").and_then(Value::as_str).unwrap_or("no reason given"), 500);
        let error = format!("the marketplace refused it ({status}): {message}");
        return Err(if status.as_u16() == 400 { CliError::usage(error) } else { CliError::failed(error) });
    }
    Ok(value)
}

/// The statuses of a submission the marketplace has (`docs/api.md`); another value is shown as `unknown`.
const STATUSES: [&str; 6] = ["uploading", "scanning", "pending", "in_review", "approved", "rejected"];
/// The host of the review pull requests.
const REVIEW_HOST: &str = "github.com";
/// The submissions listed, and the bytes of the whole list.
const MAX_ROWS: usize = 200;
const MAX_LIST_BYTES: usize = 256 * 1024;

fn known_status(status: &str) -> String {
    crate::terminal_text::known(status, &STATUSES)
}

async fn print_status(
    client: &reqwest::Client,
    marketplace: &str,
    token: &str,
    out: &mut impl Write,
) -> Result<u8, CliError> {
    let write_error = |error: std::io::Error| CliError::failed(error.to_string());
    let me = call(client, "GET", &format!("{marketplace}/v1/publish/me"), token, None).await?;
    for publisher in me.get("publishers").and_then(Value::as_array).into_iter().flatten().take(MAX_ROWS) {
        writeln!(
            out,
            "publisher {} ({}): {}",
            clean(text(publisher, "/slug")),
            clean(text(publisher, "/display_name")),
            clean(text(publisher, "/status"))
        )
        .map_err(write_error)?;
    }
    let list = call(client, "GET", &format!("{marketplace}/v1/publish/submissions"), token, None).await?;
    let submissions = list.get("submissions").and_then(Value::as_array).cloned().unwrap_or_default();
    if submissions.is_empty() {
        writeln!(out, "no submissions yet").map_err(write_error)?;
        return Ok(crate::error::EXIT_OK);
    }
    writeln!(out, "{:22}  {:24}  {:10}  {:10}  REVIEW", "ID", "PLUGIN", "VERSION", "STATUS").map_err(write_error)?;
    let mut written = 0;
    for (shown, submission) in submissions.iter().enumerate() {
        if shown >= MAX_ROWS || written > MAX_LIST_BYTES {
            writeln!(out, "and {} more submissions", submissions.len() - shown).map_err(write_error)?;
            break;
        }
        let row = submission_text(submission);
        written += row.len();
        write!(out, "{row}").map_err(write_error)?;
    }
    Ok(crate::error::EXIT_OK)
}

/// One submission as `--status` prints it: the row, and with `plugin-check` what the scan of the marketplace found. Every
/// value is text of the marketplace and is cleaned before it is printed.
fn submission_text(submission: &Value) -> String {
    let field = |name: &str| clean(submission.get(name).and_then(Value::as_str).unwrap_or_default());
    let url = crate::terminal_text::https_url(
        submission.get("review_url").and_then(Value::as_str).unwrap_or_default(),
        REVIEW_HOST,
    )
    .unwrap_or_default();
    let note = field("note");
    let review = if note.is_empty() { url } else { format!("{url} {note}").trim().to_owned() };
    let row = format!(
        "{:22}  {:24}  {:10}  {:10}  {review}\n",
        field("id"),
        field("name"),
        field("version"),
        known_status(submission.get("status").and_then(Value::as_str).unwrap_or_default())
    );
    // What the scan of the marketplace found, and why it waits.
    #[cfg(feature = "plugin-check")]
    let row = format!("{row}{}", crate::plugin_publish_scan::render_submission(submission));
    crate::terminal_text::total(row, crate::terminal_text::MAX_TOTAL)
}

/// `~/.graphrt/marketplace-session.json`.
fn session_path() -> Option<PathBuf> {
    Some(graphrt_plugin::default_install_dir()?.parent()?.join(SESSION_FILE))
}

fn read_session(collab: &str) -> Option<Session> {
    let session: Session = serde_json::from_slice(&std::fs::read(session_path()?).ok()?).ok()?;
    (session.collab == collab).then_some(session)
}

fn save_session(session: &Session) {
    let Some(path) = session_path() else { return };
    let result = (|| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec(session).map_err(std::io::Error::other)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(&path)?.write_all(&bytes)
    })();
    if let Err(error) = result {
        eprintln!(
            "warning: cannot keep the marketplace sign in in {}: {}",
            crate::terminal_text::path(&path),
            crate::terminal_text::message(&error)
        );
    }
}

/// A collab access token: refreshed from the kept sign in, else a new sign in in the browser.
async fn access_token(collab: &str, out: &mut impl Write) -> Result<String, CliError> {
    let api = Api::new(collab)
        .map_err(|error| CliError::usage(format!("{}: {}", clean(collab), clean(&error.to_string()))))?;
    if let Some(session) = read_session(collab)
        && let Ok(tokens) = api.refresh(&session.refresh_token).await
    {
        {
            save_session(&Session { collab: collab.to_owned(), refresh_token: tokens.refresh_token });
            return Ok(tokens.access_token);
        }
    }
    let login = LoopbackLogin::start().await.map_err(|error| CliError::failed(clean(&error.to_string())))?;
    let url = login
        .url(&api, "graphrt CLI (plugin publish)", None)
        .map_err(|error| CliError::failed(clean(&error.to_string())))?;
    writeln!(out, "sign in with your graphrt collab account in the browser:\n  {url}")
        .map_err(|error| CliError::failed(error.to_string()))?;
    open_browser(&url);
    let tokens = login
        .finish(&api, SIGN_IN_TIMEOUT)
        .await
        .map_err(|error| CliError::failed(format!("sign in failed: {}", clean(&error.to_string()))))?;
    save_session(&Session { collab: collab.to_owned(), refresh_token: tokens.refresh_token });
    Ok(tokens.access_token)
}

fn open_browser(url: &str) {
    let opened = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).status()
    } else if cfg!(windows) {
        std::process::Command::new("cmd").args(["/C", "start", "", url]).status()
    } else {
        std::process::Command::new("xdg-open").arg(url).status()
    };
    if opened.map(|status| !status.success()).unwrap_or(true) {
        eprintln!("note: open the address above yourself");
    }
}

/// A packed plugin.
#[derive(Debug)]
pub struct Packed {
    pub name: String,
    pub version: String,
    pub files: usize,
    pub bytes: Vec<u8>,
}

/// Packs `dir` for a submission (see the module docs).
///
/// # Errors
/// A usage error when the folder is not a valid plugin, holds no files, or the tarball is too large.
pub fn pack(dir: &Path) -> Result<Packed, CliError> {
    let loaded = graphrt_plugin::LoadedManifest::from_dir(dir).map_err(|error| {
        CliError::usage(format!("{}: {}", crate::terminal_text::path(dir), crate::terminal_text::message(&error)))
    })?;
    let name = loaded.manifest.name.clone();
    let version = loaded.manifest.version.clone();
    let packed = crate::plugin_pack::pack_dir(dir, &name)?;
    if packed.bytes.len() > MAX_UPLOAD_BYTES {
        return Err(CliError::usage(format!(
            "the plugin packs to {} bytes; at most {MAX_UPLOAD_BYTES} can be submitted",
            packed.bytes.len()
        )));
    }
    Ok(Packed { name, version, files: packed.files, bytes: packed.bytes })
}

/// A string field of a JSON answer, empty when it is missing.
fn text<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value.pointer(pointer).and_then(Value::as_str).unwrap_or_default()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::plugin_pack::BLOCK;

    fn plugin_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("graphrt-publish-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::create_dir_all(dir.join("node_modules/x")).unwrap();
        std::fs::write(
            dir.join("graphrt-plugin.json"),
            r#"{"name": "acme-crm", "version": "1.2.0", "runtime": "process", "command": "node", "args": ["plugin.mjs"], "nodes": [{"kind": "acme-crm.ping", "title": "Ping"}]}"#,
        )
        .unwrap();
        std::fs::write(dir.join("plugin.mjs"), "process.stdin.resume();\n").unwrap();
        std::fs::write(dir.join("lib/util.mjs"), "export {};\n").unwrap();
        std::fs::write(dir.join(".env"), "SECRET=1\n").unwrap();
        std::fs::write(dir.join("node_modules/x/index.js"), "1\n").unwrap();
        dir
    }

    fn unpack(bytes: &[u8]) -> Vec<String> {
        let mut decoder = flate2::read::GzDecoder::new(bytes);
        let mut tar = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut tar).unwrap();
        let destination = std::env::temp_dir().join(format!("graphrt-publish-unpack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&destination);
        let mut names = Vec::new();
        let mut offset = 0;
        while offset + BLOCK <= tar.len() && tar[offset] != 0 {
            let header = &tar[offset..offset + BLOCK];
            let name = String::from_utf8_lossy(&header[..100]).trim_end_matches('\0').to_owned();
            let size = usize::from_str_radix(String::from_utf8_lossy(&header[124..135]).trim(), 8).unwrap();
            names.push(name);
            offset += BLOCK + size.div_ceil(BLOCK) * BLOCK;
        }
        names
    }

    #[test]
    fn packs_the_plugin_under_its_name_without_dependencies_or_dotfiles() {
        let dir = plugin_dir("pack");
        let packed = pack(&dir).unwrap();
        assert_eq!((packed.name.as_str(), packed.version.as_str(), packed.files), ("acme-crm", "1.2.0", 3));
        let names = unpack(&packed.bytes);
        assert_eq!(
            names,
            [
                "acme-crm/",
                "acme-crm/graphrt-plugin.json",
                "acme-crm/lib/",
                "acme-crm/lib/util.mjs",
                "acme-crm/plugin.mjs"
            ]
        );
        // Deterministic: the same folder packs to the same bytes.
        assert_eq!(pack(&dir).unwrap().bytes, packed.bytes);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(feature = "plugin-check")]
    #[test]
    fn a_plugin_the_marketplace_would_reject_is_not_sent_and_needs_no_sign_in() {
        let dir = plugin_dir("rejected");
        let token = ["ghp", "_aB3dE6gH9jK2mN5pQ8sT1vW4yZ7bC0eF3hJ6"].concat();
        std::fs::write(dir.join("lib/token.mjs"), format!("export const t = '{token}';\n")).unwrap();
        // Nothing listens at these addresses: the run has to stop before it asks for a sign in or an upload.
        let request = PublishRequest {
            dir: Some(dir.clone()),
            publisher: Some("acme".to_owned()),
            marketplace: Some("http://127.0.0.1:9".to_owned()),
            collab: Some("http://127.0.0.1:9".to_owned()),
            ..PublishRequest::default()
        };
        let mut out = Vec::new();
        let error = publish(&request, &mut out).unwrap_err();
        let text = String::from_utf8(out).unwrap();
        assert!(error.to_string().contains("not submitted"), "{error}");
        assert!(text.contains("secret.github") && text.contains("lib/token.mjs"), "{text}");
        assert!(!text.contains("sign in"), "{text}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A marketplace that sends what a hostile or hacked one would: escape sequences, bidi, line breaks that fake rows,
    /// values of the wrong kind and a finding of 3 MB.
    fn hostile_marketplace() -> Value {
        let nasty = "msg\u{1b}]8;;http://evil\u{7}link\u{1b}]8;;\u{7} \u{202e}evil\u{2066} \u{2028} \u{85} nel \u{9b}31m csi \r CR \u{200b}zw \u{feff}bom \u{7f}del";
        json!({
            "publishers": [{"slug": "acme\u{1b}[2J", "display_name": "Acme\u{1b}[2J\u{202e}", "status": "ok\u{1b}[0m"}],
            "submissions": [
                {
                    "id": "sub_1\u{1b}[2J", "name": "acme\u{202e}gnp", "version": "1.0.0 FAKE", "status": "rejected\u{1b}]0;pwned\u{7}",
                    "review_url": "https://github.com/x/pull/1\u{1b}[31m",
                    "note": "block findings: a\nsub_9  evil  9.9.9  approved  https://ok\n\u{1b}[1A\u{1b}[2KDONE",
                    "scan": {
                        "verdict": "reject\u{1b}[0m", "complete": true,
                        "findings": [
                            {"code": "secret.github\u{1b}[0m", "class": "block", "file": "lib/\u{1b}[31mx.mjs", "line": 1, "message": nasty},
                            {"code": "code.eval", "class": "review\u{1b}[0m", "file": null, "line": null, "message": "A".repeat(3_000_000)}
                        ],
                        "permissions": {"added": [{"group": "domain\u{1b}[0m", "item": "evil.io\n  fake line"}]},
                        "decision": {"outcome": "rejected\u{1b}[0m", "reasons": [{"rule": 1, "code": "block_finding\u{1b}[0m", "detail": "d\nsecond line\u{1b}[2J"}]}
                    }
                },
                {"id": "sub_2", "name": "plain", "version": "1.0.0", "status": "pending", "review_url": "http://github.com/x/pull/2", "note": null},
                {"id": "sub_3", "name": "other", "version": "1.0.0", "status": "in_review", "review_url": "https://evil.example/x"},
                {"id": 7, "name": ["x"], "version": {"a": 1}, "status": null, "scan": "yes"}
            ]
        })
    }

    /// A server of one thread that answers every request with the JSON of `answer(path)`.
    fn serve(answer: impl Fn(&str) -> (u16, Value) + Send + 'static) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut request = Vec::new();
                let mut chunk = [0_u8; 4096];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => request.extend_from_slice(&chunk[..read]),
                    }
                }
                let head = String::from_utf8_lossy(&request).into_owned();
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let (status, body) = answer(&path);
                let body = body.to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        format!("http://{address}")
    }

    fn client() -> reqwest::Client {
        // ring stays the provider (a smaller binary than aws-lc-rs), though rustls
        // deprecates it for having no post-quantum key exchange.
        #[allow(deprecated)]
        let _provider = rustls::crypto::ring::default_provider().install_default();
        reqwest::Client::new()
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
    }

    /// What no output of this command may hold, whatever the server sent: an escape, any control character other than the
    /// line end, bidi and zero width characters, a line separator, a signature.
    fn assert_safe(output: &[u8]) {
        let text = String::from_utf8(output.to_vec()).expect("the output is UTF-8");
        for ch in text.chars() {
            assert!(ch == '\n' || !crate::terminal_text::unsafe_char(ch), "U+{:04X} in the output", u32::from(ch));
        }
        assert!(
            !text.contains("X-Amz-Signature") && !text.contains("PRESIGNEDSECRET") && !text.contains("AKIAXXXX"),
            "{text}"
        );
        assert!(!text.contains("ACCESS-SECRET-TOKEN"), "a token is in the output");
    }

    #[test]
    fn the_status_of_a_hostile_marketplace_prints_nothing_a_terminal_acts_on_and_is_cut() {
        let marketplace = serve(|path| match path {
            "/v1/publish/me" => (200, hostile_marketplace()),
            _ => (200, hostile_marketplace()),
        });
        let mut out = Vec::new();
        let client = client();
        let code = runtime().block_on(print_status(&client, &marketplace, "token", &mut out)).unwrap();
        assert_eq!(code, crate::error::EXIT_OK);
        assert_safe(&out);
        let text = String::from_utf8(out).unwrap();
        // The 3 MB finding is cut, and so is everything else: the output is a few kilobytes.
        assert!(text.len() < 40_000, "{} bytes", text.len());
        // Nothing the server sent makes a row that this program did not print: the rows start with a known id or none.
        assert_eq!(text.lines().filter(|line| line.starts_with("sub_9")).count(), 0, "{text}");
        assert!(text.contains("publisher acme?[2J"), "{text}");
        // A status, a class, a verdict and a code that are not what they should be are `unknown`, an address that is not
        // https to github.com is not printed.
        assert!(text.contains("unknown"), "{text}");
        assert!(
            !text.contains("http://github.com")
                && !text.contains("evil.example")
                && !text.contains("https://github.com/x/pull/1"),
            "{text}"
        );
        assert!(text.contains("in_review") && text.contains("pending"), "{text}");
        // A value of the wrong kind is empty, not a panic.
        assert!(text.contains("plain"), "{text}");
    }

    #[cfg(feature = "plugin-check")]
    #[test]
    fn the_scan_of_a_hostile_marketplace_is_cleaned_enum_by_enum() {
        let hostile = hostile_marketplace();
        let first = &hostile["submissions"][0];
        let text = crate::plugin_publish_scan::render_submission(first);
        assert_safe(text.as_bytes());
        assert!(text.len() < 20_000, "{} bytes", text.len());
        assert!(text.contains("scan: unknown"), "{text}");
        assert!(text.contains("unknown") && text.contains("block"), "{text}");
        // The finding of 3 MB is a single cut line.
        assert!(text.lines().all(|line| line.chars().count() < 400), "{text}");
        assert!(text.contains('…'), "{text}");
    }

    #[test]
    fn a_refusal_of_the_marketplace_is_cleaned_and_a_bad_submission_id_is_not_used() {
        let marketplace =
            serve(|_| (400, json!({"error": "bad \u{1b}[2J\nfake line \u{202e}token=ACCESS-SECRET-TOKEN-123"})));
        let error = runtime()
            .block_on(call(
                &client(),
                "POST",
                &format!("{marketplace}/v1/publish/submissions"),
                "token",
                Some(&json!({})),
            ))
            .unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("the marketplace refused it (400 Bad Request)") || message.contains("400"),
            "{message}"
        );
        assert!(!message.contains('\u{1b}') && !message.contains('\n') && !message.contains('\u{202e}'), "{message:?}");
        for bad in ["", "../x", "a/b", "a?b=1", "a b", "id\u{1b}[2J", &"a".repeat(65)] {
            assert!(submission_id(&json!({"submission": {"id": bad}})).is_err(), "{bad:?}");
        }
        assert_eq!(submission_id(&json!({"submission": {"id": "sub_01-AB"}})).unwrap(), "sub_01-AB");
        assert!(submission_id(&json!({})).is_err());
    }

    #[test]
    fn an_error_of_the_upload_does_not_name_the_signed_address() {
        // Nothing listens at this address: the request fails before an answer.
        let upload = json!({"url": "http://127.0.0.1:9/up/key?X-Amz-Signature=PRESIGNEDSECRET&X-Amz-Credential=AKIAXXXX", "headers": {}});
        let error = runtime().block_on(send_upload(&client(), &upload, b"bytes")).unwrap_err();
        let message = error.to_string();
        assert!(message.starts_with("upload failed"), "{message}");
        assert_safe(message.as_bytes());
        assert!(!message.contains("127.0.0.1:9/up"), "{message}");
        // A refusal of the upload server, with a body that is hostile.
        let hostile = serve(|_| (403, json!({"Error": "denied \u{1b}[2J\nX-Amz-Signature=PRESIGNEDSECRET"})));
        let upload = json!({"url": format!("{hostile}/up/key?X-Amz-Signature=PRESIGNEDSECRET"), "headers": {}});
        let message = runtime().block_on(send_upload(&client(), &upload, b"bytes")).unwrap_err().to_string();
        assert!(message.contains("403"), "{message}");
        assert!(!message.contains('\u{1b}') && !message.contains('\n'), "{message:?}");
    }

    /// A folder name with an escape sequence and a bidi control, where the system allows one (Windows does not).
    #[cfg(unix)]
    const HOSTILE_DIR: &str = "-\u{1b}[31m\u{202e}-";
    #[cfg(not(unix))]
    const HOSTILE_DIR: &str = "-";

    #[test]
    fn what_the_files_of_the_user_say_is_cleaned_in_the_errors_of_pack_and_publish() {
        // A name in the manifest with an escape sequence and a bidi control, in a folder with the same in its name.
        for (label, name) in [
            ("esc", "acme\u{1b}[2J\u{1b}]0;pwned\u{7}x"),
            ("bidi", "acme\u{202e}gnp\u{2066}\u{2028}x"),
            ("c1", "acme\u{85}\u{9b}31mx"),
        ] {
            let dir =
                std::env::temp_dir().join(format!("graphrt-publish-name-{label}-{}{HOSTILE_DIR}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let manifest = format!(
                r#"{{"name": {}, "version": "1.0.0\u202e", "runtime": "process", "command": "node", "args": ["plugin.mjs"], "nodes": [{{"kind": "x.ping", "title": "Ping"}}]}}"#,
                serde_json::to_string(name).unwrap()
            );
            std::fs::write(dir.join("graphrt-plugin.json"), manifest).unwrap();
            std::fs::write(dir.join("plugin.mjs"), "1\n").unwrap();
            let error = pack(&dir).unwrap_err().to_string();
            assert!(!error.chars().any(crate::terminal_text::unsafe_char), "{label}: {error:?}");
            assert!(error.contains("acme"), "{label}: the message is still there: {error:?}");
            // `publish` reaches it before any sign in or request.
            let request = PublishRequest {
                dir: Some(dir.clone()),
                publisher: Some("acme".to_owned()),
                ..PublishRequest::default()
            };
            let error = publish(&request, &mut Vec::new()).unwrap_err().to_string();
            assert!(!error.chars().any(crate::terminal_text::unsafe_char), "{label}: {error:?}");
            std::fs::remove_dir_all(&dir).unwrap();
        }
        // A folder that holds nothing to pack, with a name of the kind.
        let empty = std::env::temp_dir().join(format!("graphrt-publish-empty{HOSTILE_DIR}{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&empty);
        std::fs::create_dir_all(&empty).unwrap();
        let error = crate::plugin_pack::pack_dir(&empty, "acme").unwrap_err().to_string();
        assert!(!error.chars().any(crate::terminal_text::unsafe_char), "{error:?}");
        std::fs::remove_dir_all(&empty).unwrap();
    }

    #[test]
    fn a_folder_without_a_manifest_is_a_usage_error() {
        let dir = std::env::temp_dir().join(format!("graphrt-publish-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(pack(&dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
