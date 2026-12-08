//! Files in and out of plugin nodes (`permissions.files`).
//!
//! With `read`, every file value in a node's config reaches the plugin as
//! bytes: a process plugin gets a read only copy in a temporary directory of
//! its own for that request, an HTTP or WebAssembly plugin gets the bytes
//! inline as base64 (up to [`MAX_INLINE_FILE_BYTES`]). Images go through the
//! host's [`ImagePreparer`] first, the same check `vision` inputs get (real
//! type, bounded size, no metadata, downscaled).
//!
//! With `write`, a plugin returns `{"$file_out": {"path" | "data_base64",
//! "name", "mime"}}` anywhere in its outputs. The host reads the file (a path
//! must lie inside the request's output directory), hands it to the
//! [`PluginFileStore`] for the run's user and puts the stored file value in
//! its place.
//!
//! Only real file values are sent as files: they are recognised while the
//! config is rendered, never by the shape of a JSON object, so a user input
//! that looks like a file value stays plain JSON.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use futures::future::BoxFuture;
use graphrt_core::file::{FileError, FileResolver, ImagePreparer, base64_decode, base64_encode, decode_data_url};
use graphrt_core::node::{NodeContext, NodeError};
use graphrt_core::pool::{Selector, VariablePool};
use graphrt_core::value::{File, FileKind, Value};
use serde::Deserialize;
use tokio::io::AsyncReadExt;

use crate::manifest::{FileAccess, PluginManifest, Runtime};
use crate::render::{SecretExposure, ToJson, plain_json, render_config, render_with};

/// Key of a file a plugin returns: `{"$file_out": {...}}`.
pub const FILE_OUT_KEY: &str = "$file_out";
/// Most files sent with, or returned by, one request.
pub const MAX_FILES_PER_REQUEST: usize = 16;
/// Largest file sent inline (base64) to an HTTP or WebAssembly plugin.
pub const MAX_INLINE_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// Where the files plugin nodes return are kept.
///
/// Hosts register one in the run's services as `Arc<dyn PluginFileStore>`
/// (the CLI stores them in the `--workspace`). Without one, a plugin that
/// returns a file fails the node.
pub trait PluginFileStore: Send + Sync + fmt::Debug {
    /// Store `bytes` a plugin returned and give the file value naming them.
    ///
    /// `scope` is the run's user (`sys.user_id`), `None` when the run has
    /// none: a store that keeps one directory per user must refuse to store
    /// without it. `mime_type` is what the plugin says the file is: the store
    /// judges the type from the bytes and refuses a file that is not what it
    /// claims.
    fn store<'a>(
        &'a self,
        scope: Option<&'a str>,
        name: &'a str,
        mime_type: Option<&'a str>,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<File, FileError>>;
}

/// What a plugin's nodes may do with files, from its manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FilePolicy {
    read: bool,
    write: bool,
    /// The plugin runs on this machine (a process): files travel as paths.
    local: bool,
    max_file_bytes: u64,
}

impl FilePolicy {
    /// Whether requests of this plugin use a directory on this machine, and
    /// whether the plugin writes in it.
    #[cfg(feature = "sandbox")]
    pub(crate) fn local_dir(self) -> Option<bool> {
        (self.local && (self.read || self.write)).then_some(self.write)
    }

    pub(crate) fn of(manifest: &PluginManifest) -> Self {
        Self {
            read: manifest.permissions.allows_files(FileAccess::Read),
            write: manifest.permissions.allows_files(FileAccess::Write),
            local: matches!(manifest.runtime, Runtime::Process(_)),
            max_file_bytes: manifest.limits.max_file_bytes,
        }
    }
}

/// A node's config rendered for one request, with the request's directory.
#[derive(Debug)]
pub(crate) struct PreparedRequest {
    pub config: serde_json::Value,
    /// Holds the files of a process plugin's request; removed when dropped.
    pub dir: Option<RequestDir>,
}

/// Render `config`, sending the file values it holds as the policy says.
pub(crate) async fn prepare(
    policy: FilePolicy,
    plugin: &str,
    config: &serde_json::Map<String, serde_json::Value>,
    ctx: &NodeContext,
    expose_secrets: &SecretExposure,
) -> Result<PreparedRequest, NodeError> {
    let mut found = FindFiles { expose: expose_secrets.clone(), files: Vec::new() };
    if policy.read {
        render_with(config, &ctx.pool, &mut found);
    }
    let files = found.files;
    if files.len() > MAX_FILES_PER_REQUEST {
        return Err(NodeError::fatal(
            "plugin_file",
            format!(
                "plugin `{plugin}`: the config holds {} files, at most {MAX_FILES_PER_REQUEST} are sent",
                files.len()
            ),
        ));
    }
    let dir =
        if policy.local && (policy.write || !files.is_empty()) { Some(RequestDir::create(plugin)?) } else { None };
    if files.is_empty() {
        return Ok(PreparedRequest { config: render_config(config, &ctx.pool, expose_secrets.clone()), dir });
    }
    let mut sent = Vec::with_capacity(files.len());
    for (index, file) in files.iter().enumerate() {
        let json = send_file(policy, ctx, file, index, dir.as_ref()).await.map_err(|e| {
            let message = format!("plugin `{plugin}`: input file `{}`: {}", file.name, e.message);
            e.with_message(message)
        })?;
        sent.push(json);
    }
    let mut replace = ReplaceFiles { expose: expose_secrets.clone(), files: &files, sent: &sent };
    Ok(PreparedRequest { config: render_with(config, &ctx.pool, &mut replace), dir })
}

/// `node.run` params with `output_dir` when the request has a directory.
pub(crate) fn with_output_dir(mut params: serde_json::Value, dir: Option<&RequestDir>) -> serde_json::Value {
    if let (Some(dir), Some(map)) = (dir, params.as_object_mut()) {
        map.insert("output_dir".into(), serde_json::Value::String(dir.output().to_string_lossy().into_owned()));
    }
    params
}

/// Collects the file values a config refers to (first pass of [`prepare`]).
struct FindFiles {
    expose: SecretExposure,
    files: Vec<Arc<File>>,
}

impl FindFiles {
    fn visit(&mut self, value: &Value) {
        match value {
            Value::File(file) if !self.files.iter().any(|seen| seen == file) => self.files.push(Arc::clone(file)),
            Value::Array(items) => items.iter().for_each(|item| self.visit(item)),
            Value::Object(map) => map.values().for_each(|item| self.visit(item)),
            _ => {}
        }
    }
}

impl ToJson for FindFiles {
    fn exposure(&self) -> &SecretExposure {
        &self.expose
    }

    fn to_json(&mut self, value: &Value) -> serde_json::Value {
        self.visit(value);
        serde_json::Value::Null
    }
}

/// Writes every file value as the JSON that was prepared for it.
struct ReplaceFiles<'a> {
    expose: SecretExposure,
    files: &'a [Arc<File>],
    sent: &'a [serde_json::Value],
}

impl ToJson for ReplaceFiles<'_> {
    fn exposure(&self) -> &SecretExposure {
        &self.expose
    }

    fn to_json(&mut self, value: &Value) -> serde_json::Value {
        let exposed = self.expose == SecretExposure::All;
        self.convert(value, exposed)
    }

    fn to_json_at(&mut self, value: &Value, selector: &Selector) -> serde_json::Value {
        let exposed = self.expose.allows(selector.name());
        self.convert(value, exposed)
    }
}

impl ReplaceFiles<'_> {
    /// `value` as JSON: file values as what was sent for them, secrets in plaintext when `exposed`.
    fn convert(&self, value: &Value, exposed: bool) -> serde_json::Value {
        match value {
            Value::File(file) => {
                let index = self.files.iter().position(|seen| seen == file);
                index.and_then(|index| self.sent.get(index)).cloned().unwrap_or(serde_json::Value::Null)
            }
            Value::Array(items) => {
                serde_json::Value::Array(items.iter().map(|item| self.convert(item, exposed)).collect())
            }
            Value::Object(map) => serde_json::Value::Object(
                map.iter().map(|(key, item)| (key.clone(), self.convert(item, exposed))).collect(),
            ),
            other => plain_json(other, exposed),
        }
    }
}

/// Read one input file and give the JSON the plugin receives for it.
async fn send_file(
    policy: FilePolicy,
    ctx: &NodeContext,
    file: &File,
    index: usize,
    dir: Option<&RequestDir>,
) -> Result<serde_json::Value, NodeError> {
    let (bytes, mime) = read_input(policy, ctx, file).await?;
    let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let name = name_for_type(&file.name, mime.as_deref());
    let mut json = serde_json::Map::new();
    json.insert("$file".into(), serde_json::Value::Bool(true));
    json.insert("name".into(), serde_json::Value::String(name.clone()));
    json.insert("kind".into(), serde_json::to_value(file.kind).unwrap_or(serde_json::Value::Null));
    json.insert("mime_type".into(), mime.map_or(serde_json::Value::Null, serde_json::Value::String));
    json.insert("size".into(), serde_json::Value::from(size));
    json.insert(
        "extension".into(),
        extension_of(&name).map_or(serde_json::Value::Null, |e| serde_json::Value::String(e.to_ascii_lowercase())),
    );
    match dir {
        Some(dir) => {
            let path = dir.write_input(index, &name, bytes).await?;
            json.insert("path".into(), serde_json::Value::String(path.to_string_lossy().into_owned()));
        }
        None if size > MAX_INLINE_FILE_BYTES => {
            return Err(NodeError::fatal(
                "plugin_file",
                format!(
                    "it is {size} bytes, above the {MAX_INLINE_FILE_BYTES} bytes sent inline to an HTTP or \
                     WebAssembly plugin"
                ),
            ));
        }
        None => {
            json.insert("data_base64".into(), serde_json::Value::String(base64_encode(&bytes)));
        }
    }
    Ok(serde_json::Value::Object(json))
}

/// The bytes of an input file and their media type. Images go through the
/// host's image check when it has one.
async fn read_input(
    policy: FilePolicy,
    ctx: &NodeContext,
    file: &File,
) -> Result<(Vec<u8>, Option<String>), NodeError> {
    let is_image = file.kind == FileKind::Image || file.mime_type.as_deref().is_some_and(|m| m.starts_with("image/"));
    if is_image && let Some(preparer) = ctx.service::<Arc<dyn ImagePreparer>>() {
        match preparer.prepare(file).await {
            Ok(url) if url.starts_with("data:") => {
                let content = decode_data_url(&file.name, &url, policy.max_file_bytes).map_err(file_error)?;
                return Ok((content.bytes, content.mime_type));
            }
            // An image the preparer leaves to its URL (`https://`) is read as it is.
            Ok(_) | Err(FileError::Unsupported(_)) => {}
            Err(e) => return Err(file_error(e)),
        }
    }
    let resolver = ctx
        .service::<Arc<dyn FileResolver>>()
        .ok_or_else(|| NodeError::fatal("missing_service", "no file resolver configured"))?;
    let content = resolver.read(file, policy.max_file_bytes).await.map_err(file_error)?;
    let mime = content.mime_type.or_else(|| file.mime_type.clone());
    Ok((content.bytes, mime))
}

/// A file name whose extension says what the bytes are, for images the check
/// re-encoded (a HEIC photo arrives as JPEG).
fn name_for_type(name: &str, mime: Option<&str>) -> String {
    let wanted = match mime {
        Some("image/jpeg") => "jpg",
        Some("image/png") => "png",
        Some("image/webp") => "webp",
        Some("image/gif") => "gif",
        _ => return name.to_owned(),
    };
    let (stem, current) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, Some(extension.to_ascii_lowercase())),
        _ => (name, None),
    };
    match current.as_deref() {
        Some(e) if e == wanted || (wanted == "jpg" && e == "jpeg") => name.to_owned(),
        _ => format!("{stem}.{wanted}"),
    }
}

fn extension_of(name: &str) -> Option<&str> {
    name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()).map(|(_, extension)| extension)
}

fn file_error(error: FileError) -> NodeError {
    if error.is_retryable() {
        NodeError::new("plugin_file", error.to_string())
    } else {
        NodeError::fatal("plugin_file", error.to_string())
    }
}

/// A file the plugin returned (the value of `$file_out`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileOut {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    data_base64: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    mime: Option<String>,
}

/// The `$file_out` value when `json` is exactly `{"$file_out": ...}`.
fn file_out(json: &serde_json::Value) -> Option<&serde_json::Value> {
    let map = json.as_object()?;
    if map.len() == 1 { map.get(FILE_OUT_KEY) } else { None }
}

fn find_file_outs<'a>(json: &'a serde_json::Value, found: &mut Vec<&'a serde_json::Value>) {
    if let Some(spec) = file_out(json) {
        found.push(spec);
        return;
    }
    match json {
        serde_json::Value::Array(items) => items.iter().for_each(|item| find_file_outs(item, found)),
        serde_json::Value::Object(map) => map.values().for_each(|item| find_file_outs(item, found)),
        _ => {}
    }
}

/// Store the files a `node.run` result returns and give its outputs with
/// those files in place. `None` when the outputs hold no `$file_out`: they
/// are converted as usual then.
pub(crate) async fn take_output_files(
    policy: FilePolicy,
    plugin: &str,
    ctx: &NodeContext,
    dir: Option<&RequestDir>,
    result: &mut serde_json::Value,
) -> Result<Option<Vec<(String, Value)>>, NodeError> {
    let Some(outputs) = result.get_mut("outputs") else { return Ok(None) };
    let mut specs = Vec::new();
    find_file_outs(outputs, &mut specs);
    if specs.is_empty() {
        return Ok(None);
    }
    let fail = |message: String| NodeError::fatal("plugin_protocol", format!("plugin `{plugin}`: {message}"));
    if !policy.write {
        return Err(fail(format!(
            "returned a `{FILE_OUT_KEY}` but its manifest does not ask for `permissions.files: [write]`"
        )));
    }
    if specs.len() > MAX_FILES_PER_REQUEST {
        return Err(fail(format!("returned {} files, at most {MAX_FILES_PER_REQUEST} are kept", specs.len())));
    }
    let store = ctx.service::<Arc<dyn PluginFileStore>>().ok_or_else(|| {
        NodeError::fatal(
            "missing_service",
            format!("plugin `{plugin}` returned a file but there is no workspace to keep it in (`--workspace`)"),
        )
    })?;
    let scope = sys_user(&ctx.pool);
    let mut stored = Vec::with_capacity(specs.len());
    for (index, spec) in specs.iter().enumerate() {
        let spec: FileOut = serde_json::from_value((*spec).clone())
            .map_err(|e| fail(format!("output file #{}: invalid `{FILE_OUT_KEY}`: {e}", index + 1)))?;
        let (bytes, default_name) = read_output(policy, dir, &spec)
            .await
            .map_err(|message| fail(format!("output file #{}: {message}", index + 1)))?;
        let name = spec.name.as_deref().filter(|name| !name.trim().is_empty()).unwrap_or(&default_name);
        let file = store.store(scope.as_deref(), name, spec.mime.as_deref(), bytes).await.map_err(|e| {
            file_error(e).with_message(format!("plugin `{plugin}`: output file `{name}` was not stored"))
        })?;
        stored.push(file);
    }
    let outputs = std::mem::replace(outputs, serde_json::Value::Object(serde_json::Map::new()));
    let serde_json::Value::Object(outputs) = outputs else { return Ok(None) };
    let mut stored = stored.into_iter();
    Ok(Some(outputs.into_iter().map(|(key, json)| (key, with_files(json, &mut stored))).collect()))
}

/// Convert a JSON output, putting the stored files where the plugin returned
/// `$file_out` values (found in the same order as [`find_file_outs`]).
fn with_files(json: serde_json::Value, stored: &mut impl Iterator<Item = File>) -> Value {
    if file_out(&json).is_some() {
        return stored.next().map_or(Value::Null, Value::from);
    }
    match json {
        serde_json::Value::Array(items) => {
            Value::array(items.into_iter().map(|item| with_files(item, stored)).collect::<Vec<_>>())
        }
        serde_json::Value::Object(map) => {
            Value::object(map.into_iter().map(|(key, item)| (key, with_files(item, stored))).collect::<Vec<_>>())
        }
        other => Value::from_json(other),
    }
}

/// The run's user, the scope a stored file belongs to.
fn sys_user(pool: &VariablePool) -> Option<String> {
    match pool.get(&graphrt_core::pool::Selector::of(graphrt_core::pool::SYS, "user_id")) {
        Some(Value::String(user)) if !user.trim().is_empty() => Some(user.to_string()),
        _ => None,
    }
}

/// The bytes of a returned file and the name it has when the plugin gives none.
async fn read_output(
    policy: FilePolicy,
    dir: Option<&RequestDir>,
    spec: &FileOut,
) -> Result<(Vec<u8>, String), String> {
    match (&spec.path, &spec.data_base64) {
        (Some(path), None) => {
            let dir = dir.ok_or("`path` is only for process plugins, return `data_base64`")?;
            dir.read_output(path, policy.max_file_bytes).await
        }
        (None, Some(data)) => {
            // Refuse before decoding: base64 holds 3 bytes per 4 characters.
            let estimate = u64::try_from(data.len() / 4 * 3).unwrap_or(u64::MAX);
            if estimate > policy.max_file_bytes.saturating_add(3) {
                return Err(format!("it is larger than the {} byte limit", policy.max_file_bytes));
            }
            let bytes = base64_decode(data).ok_or("`data_base64` is not valid base64")?;
            if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > policy.max_file_bytes {
                return Err(format!("it is larger than the {} byte limit", policy.max_file_bytes));
            }
            Ok((bytes, "file".to_owned()))
        }
        _ => Err("give exactly one of `path` and `data_base64`".to_owned()),
    }
}

/// The directory under which the request directories of `plugin` live, one per
/// host process and plugin. A sandbox grants the plugin this directory
/// instead of each request's, which does not exist yet when the process starts.
pub(crate) fn exchange_base(plugin: &str) -> PathBuf {
    std::env::temp_dir().join(format!("graphrt-plugin-{}-{plugin}", std::process::id()))
}

/// [`exchange_base`], created owner-only when it is missing.
pub(crate) fn ensure_exchange_base(plugin: &str) -> std::io::Result<PathBuf> {
    let base = exchange_base(plugin);
    match private_dir(&base) {
        Ok(()) => Ok(base),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // Ours from an earlier request, not a link or a folder somebody else made first.
            let metadata = std::fs::symlink_metadata(&base)?;
            if metadata.is_dir() && is_ours_and_private(&metadata) { Ok(base) } else { Err(e) }
        }
        Err(e) => Err(e),
    }
}

/// Whether `metadata` is of a folder of this user that nobody else can enter.
#[cfg(unix)]
fn is_ours_and_private(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    // `/proc/self` belongs to the user the process runs as; where it is missing, only the mode can be checked.
    let ours = std::fs::metadata("/proc/self").map(|own| own.uid() == metadata.uid()).unwrap_or(true);
    ours && metadata.permissions().mode() & 0o077 == 0
}

#[cfg(not(unix))]
fn is_ours_and_private(_metadata: &std::fs::Metadata) -> bool {
    true
}

/// The temporary directory of one request of a process plugin: `in/` holds
/// the input files (read only), `out/` is where the plugin writes files it
/// returns. Removed when dropped.
#[derive(Debug)]
pub(crate) struct RequestDir {
    root: PathBuf,
}

impl RequestDir {
    fn create(plugin: &str) -> Result<Self, NodeError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let fail = |e: std::io::Error| {
            NodeError::new("plugin_file", format!("plugin `{plugin}`: cannot create a directory for its files: {e}"))
        };
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or_default();
        let unique =
            format!("graphrt-plugin-{}-{}-{nanos:08x}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let root = ensure_exchange_base(plugin).map_err(fail)?.join(unique);
        // `create` fails when the name exists, so nobody else's directory is used.
        private_dir(&root).map_err(fail)?;
        let dir = Self { root };
        private_dir(&dir.input()).map_err(fail)?;
        private_dir(&dir.output()).map_err(fail)?;
        Ok(dir)
    }

    fn input(&self) -> PathBuf {
        self.root.join("in")
    }

    pub(crate) fn output(&self) -> PathBuf {
        self.root.join("out")
    }

    /// Write input file `index` and make it read only.
    async fn write_input(&self, index: usize, name: &str, bytes: Vec<u8>) -> Result<PathBuf, NodeError> {
        let path = self.input().join(format!("{index}-{}", safe_name(name)));
        let fail = |e: std::io::Error| NodeError::new("plugin_file", format!("cannot write it for the plugin: {e}"));
        tokio::fs::write(&path, bytes).await.map_err(fail)?;
        let mut permissions = tokio::fs::metadata(&path).await.map_err(fail)?.permissions();
        permissions.set_readonly(true);
        tokio::fs::set_permissions(&path, permissions).await.map_err(fail)?;
        Ok(path)
    }

    /// Read a file the plugin returned by path: it must be a regular file
    /// inside `out/`, also after following links.
    async fn read_output(&self, raw: &str, max_bytes: u64) -> Result<(Vec<u8>, String), String> {
        let output = self.output();
        let given = Path::new(raw);
        let candidate = if given.is_absolute() { given.to_path_buf() } else { output.join(given) };
        let real = tokio::fs::canonicalize(&candidate).await.map_err(|e| format!("cannot open `{raw}`: {e}"))?;
        let base = tokio::fs::canonicalize(&output).await.map_err(|e| format!("output directory: {e}"))?;
        if !real.starts_with(&base) || real == base {
            return Err(format!("`{raw}` is not inside the request's output directory"));
        }
        let mut file = tokio::fs::File::open(&real).await.map_err(|e| format!("cannot open `{raw}`: {e}"))?;
        let metadata = file.metadata().await.map_err(|e| format!("cannot read `{raw}`: {e}"))?;
        if !metadata.is_file() {
            return Err(format!("`{raw}` is not a regular file"));
        }
        if metadata.len() > max_bytes {
            return Err(format!("`{raw}` is {} bytes, above the {max_bytes} byte limit", metadata.len()));
        }
        let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
        let mut limited = (&mut file).take(max_bytes.saturating_add(1));
        limited.read_to_end(&mut bytes).await.map_err(|e| format!("cannot read `{raw}`: {e}"))?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > max_bytes {
            return Err(format!("`{raw}` grew above the {max_bytes} byte limit"));
        }
        let name = real.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".to_owned());
        Ok((bytes, name))
    }
}

impl Drop for RequestDir {
    fn drop(&mut self) {
        // Read only inputs cannot be removed on Windows until they are writable again.
        if let Ok(entries) = std::fs::read_dir(self.input()) {
            for entry in entries.flatten() {
                if let Ok(metadata) = entry.metadata() {
                    let mut permissions = metadata.permissions();
                    #[allow(clippy::permissions_set_readonly_false)]
                    permissions.set_readonly(false);
                    // A failure shows up as the removal below failing.
                    let _ = std::fs::set_permissions(entry.path(), permissions);
                }
            }
        }
        if let Err(e) = std::fs::remove_dir_all(&self.root) {
            eprintln!("graphrt: cannot remove plugin file directory `{}`: {e}", self.root.display());
        }
    }
}

/// Create a directory only its owner can enter.
fn private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut builder = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(path)
    }
}

/// A file name safe on every platform: letters, digits, `.`, `-` and `_`.
fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = last
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .take(80)
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() { "file".to_owned() } else { trimmed.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_type_of_the_bytes() {
        assert_eq!(name_for_type("photo.heic", Some("image/jpeg")), "photo.jpg");
        assert_eq!(name_for_type("photo.JPEG", Some("image/jpeg")), "photo.JPEG");
        assert_eq!(name_for_type("scan", Some("image/png")), "scan.png");
        assert_eq!(name_for_type("notes.txt", Some("text/plain")), "notes.txt");
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("foto baju (1).jpg"), "foto_baju__1_.jpg");
        assert_eq!(safe_name(".."), "file");
    }

    #[test]
    fn finds_file_outs_at_any_depth() {
        let outputs = serde_json::json!({
            "image": {"$file_out": {"path": "a.png"}},
            "list": [{"$file_out": {"data_base64": "aGk="}}, {"$file_out": {}, "other": 1}],
            "text": "no"
        });
        let mut found = Vec::new();
        find_file_outs(&outputs, &mut found);
        assert_eq!(found.len(), 2);
        let mut stored =
            vec![File { name: "a.png".into(), ..File::default() }, File { name: "b.txt".into(), ..File::default() }]
                .into_iter();
        let converted = with_files(outputs["list"].clone(), &mut stored);
        // The first file was taken by `image` in a real walk; here the list takes it.
        assert_eq!(
            converted.as_array().and_then(|items| items.first()).and_then(Value::as_file).map(|f| f.name.as_str()),
            Some("a.png")
        );
        // An object with more keys than `$file_out` is plain JSON.
        assert!(converted.as_array().and_then(|items| items.get(1)).and_then(Value::as_file).is_none());
    }

    #[tokio::test]
    async fn request_dirs_keep_outputs_inside_and_go_away() {
        let dir = RequestDir::create("test").unwrap();
        let root = dir.root.clone();
        let input = dir.write_input(0, "a/b.txt", b"hello".to_vec()).await.unwrap();
        assert!(input.starts_with(dir.input()));
        assert!(std::fs::metadata(&input).unwrap().permissions().readonly());
        std::fs::write(dir.output().join("cut.png"), b"png").unwrap();
        let (bytes, name) = dir.read_output("cut.png", 10).await.unwrap();
        assert_eq!((bytes.as_slice(), name.as_str()), (b"png".as_slice(), "cut.png"));
        let absolute = dir.output().join("cut.png");
        assert!(dir.read_output(&absolute.to_string_lossy(), 10).await.is_ok());
        assert!(dir.read_output("cut.png", 2).await.unwrap_err().contains("limit"));
        assert!(dir.read_output("../in/0-b.txt", 10).await.unwrap_err().contains("not inside"));
        assert!(dir.read_output(&input.to_string_lossy(), 10).await.unwrap_err().contains("not inside"));
        assert!(dir.read_output(".", 10).await.is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&input, dir.output().join("link.txt")).unwrap();
            assert!(dir.read_output("link.txt", 10).await.unwrap_err().contains("not inside"));
        }
        drop(dir);
        assert!(!root.exists());
    }
}
