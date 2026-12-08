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
    let _provider = rustls::crypto::ring::default_provider().install_default();
    let collab = request.collab.clone().unwrap_or_else(|| DEFAULT_COLLAB_URL.to_owned());
    let marketplace = marketplace_url(request.marketplace.as_deref());
    let write_error = |error: std::io::Error| CliError::failed(error.to_string());
    if request.sign_out {
        if let Some(path) = session_path()
            && path.exists()
        {
            {
                std::fs::remove_file(&path)
                    .map_err(|error| CliError::failed(format!("cannot remove {}: {error}", path.display())))?;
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
    let client = reqwest::Client::builder()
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
        "submitting {} {} ({} bytes, {} files) as publisher `{publisher}`",
        packed.name,
        packed.version,
        packed.bytes.len(),
        packed.files
    )
    .map_err(write_error)?;
    let mut body = json!({
        "publisher": publisher,
        "name": packed.name,
        "version": packed.version,
        "size_bytes": packed.bytes.len(),
        "sha256": hex(&Sha256::digest(&packed.bytes)),
    });
    if let Some(name) = &request.publisher_name
        && let Some(object) = body.as_object_mut()
    {
        object.insert("publisher_name".to_owned(), json!(name));
    }
    let created = call(&client, "POST", &format!("{marketplace}/v1/publish/submissions"), &token, Some(&body)).await?;
    let id = text(&created, "/submission/id").to_owned();
    let upload = created.get("upload").cloned().unwrap_or(Value::Null);
    let url = upload
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| CliError::failed("the marketplace sent no upload address"))?;
    let mut put = client.put(url).body(packed.bytes.clone());
    if let Some(headers) = upload.get("headers").and_then(Value::as_object) {
        for (name, value) in headers {
            if let Some(value) = value.as_str() {
                put = put.header(name.as_str(), value);
            }
        }
    }
    let uploaded = put.send().await.map_err(|error| CliError::failed(format!("upload failed: {error}")))?;
    if !uploaded.status().is_success() {
        let status = uploaded.status();
        let text = uploaded.text().await.unwrap_or_default();
        return Err(CliError::failed(format!(
            "upload failed ({status}): {}",
            text.chars().take(300).collect::<String>()
        )));
    }
    let queued =
        call(&client, "POST", &format!("{marketplace}/v1/publish/submissions/{id}/complete"), &token, Some(&json!({})))
            .await?;
    writeln!(
        out,
        "submitted: {id} is {}. Graphrt reviews it in a pull request of Graphrt/graphrt-plugins; follow it with `graphrt plugin publish --status`.",
        queued.get("status").and_then(Value::as_str).unwrap_or("queued")
    )
    .map_err(write_error)?;
    Ok(crate::error::EXIT_OK)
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
    let response = request.send().await.map_err(|error| CliError::failed(format!("{url}: {error}")))?;
    let status = response.status();
    let value: Value = response.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let message = value.get("error").and_then(Value::as_str).unwrap_or("no reason given");
        let error = format!("the marketplace refused it ({status}): {message}");
        return Err(if status.as_u16() == 400 { CliError::usage(error) } else { CliError::failed(error) });
    }
    Ok(value)
}

async fn print_status(
    client: &reqwest::Client,
    marketplace: &str,
    token: &str,
    out: &mut impl Write,
) -> Result<u8, CliError> {
    let write_error = |error: std::io::Error| CliError::failed(error.to_string());
    let me = call(client, "GET", &format!("{marketplace}/v1/publish/me"), token, None).await?;
    for publisher in me.get("publishers").and_then(Value::as_array).into_iter().flatten() {
        writeln!(
            out,
            "publisher {} ({}): {}",
            text(publisher, "/slug"),
            text(publisher, "/display_name"),
            text(publisher, "/status")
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
    for submission in submissions {
        let text = |field: &str| submission.get(field).and_then(Value::as_str).unwrap_or_default().to_owned();
        let review = match (text("review_url"), text("note")) {
            (url, note) if !note.is_empty() => format!("{url} {note}").trim().to_owned(),
            (url, _) => url,
        };
        writeln!(
            out,
            "{:22}  {:24}  {:10}  {:10}  {review}",
            text("id"),
            text("name"),
            text("version"),
            text("status")
        )
        .map_err(write_error)?;
        // What the scan of the marketplace found, and why it waits.
        #[cfg(feature = "plugin-check")]
        write!(out, "{}", crate::plugin_publish_scan::render_submission(&submission)).map_err(write_error)?;
    }
    Ok(crate::error::EXIT_OK)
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
        eprintln!("warning: cannot keep the marketplace sign in in {}: {error}", path.display());
    }
}

/// A collab access token: refreshed from the kept sign in, else a new sign in in the browser.
async fn access_token(collab: &str, out: &mut impl Write) -> Result<String, CliError> {
    let api = Api::new(collab).map_err(|error| CliError::usage(format!("{collab}: {error}")))?;
    if let Some(session) = read_session(collab)
        && let Ok(tokens) = api.refresh(&session.refresh_token).await
    {
        {
            save_session(&Session { collab: collab.to_owned(), refresh_token: tokens.refresh_token });
            return Ok(tokens.access_token);
        }
    }
    let login = LoopbackLogin::start().await.map_err(|error| CliError::failed(error.to_string()))?;
    let url =
        login.url(&api, "graphrt CLI (plugin publish)", None).map_err(|error| CliError::failed(error.to_string()))?;
    writeln!(out, "sign in with your graphrt collab account in the browser:\n  {url}")
        .map_err(|error| CliError::failed(error.to_string()))?;
    open_browser(&url);
    let tokens = login
        .finish(&api, SIGN_IN_TIMEOUT)
        .await
        .map_err(|error| CliError::failed(format!("sign in failed: {error}")))?;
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
    let loaded = graphrt_plugin::LoadedManifest::from_dir(dir)
        .map_err(|error| CliError::usage(format!("{}: {error}", dir.display())))?;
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

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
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

    #[test]
    fn a_folder_without_a_manifest_is_a_usage_error() {
        let dir = std::env::temp_dir().join(format!("graphrt-publish-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(pack(&dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
