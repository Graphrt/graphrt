//! Local [`FileResolver`]s: [`LocalDirResolver`] serves `local_file`
//! references from one root directory (`--files-dir`), refusing any path that
//! escapes it; [`AttachedFiles`] serves the files of `graphrt run --file`.

use std::path::{Component, Path, PathBuf};

use futures::future::BoxFuture;
use graphrt_core::file::{FileBytes, FileError, FileResolver};
use graphrt_core::value::{File, FileTransfer};

/// Resolves `local_file` / `tool_file` references relative to `root`.
#[derive(Clone, Debug)]
pub struct LocalDirResolver {
    root: PathBuf,
}

impl LocalDirResolver {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Join `reference` to the root, rejecting absolute paths and `..` components.
    fn path_for(&self, name: &str, reference: &str) -> Result<PathBuf, FileError> {
        let rel = Path::new(reference);
        let safe = rel.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        if !safe || reference.is_empty() {
            return Err(FileError::Denied { name: name.to_owned(), reason: "path escapes the files directory".into() });
        }
        Ok(self.root.join(rel))
    }
}

impl FileResolver for LocalDirResolver {
    fn read<'a>(&'a self, file: &'a File, max_bytes: u64) -> BoxFuture<'a, Result<FileBytes, FileError>> {
        Box::pin(async move {
            if !matches!(file.transfer, FileTransfer::LocalFile | FileTransfer::ToolFile) {
                return Err(FileError::Unsupported(file.name.clone()));
            }
            let Some(reference) = file.reference.as_deref() else {
                return Err(FileError::Unsupported(file.name.clone()));
            };
            let name = file.name.clone();
            let path = self.path_for(&name, reference)?;
            let io = |e: std::io::Error| match e.kind() {
                std::io::ErrorKind::NotFound => FileError::NotFound { name: name.clone() },
                _ => FileError::Io { name: name.clone(), message: e.to_string() },
            };
            // Resolve symlinks and require the real path to stay inside the real root.
            let root = tokio::fs::canonicalize(&self.root).await.map_err(io)?;
            let real = tokio::fs::canonicalize(&path).await.map_err(io)?;
            if !real.starts_with(&root) {
                return Err(FileError::Denied { name, reason: "path escapes the files directory".into() });
            }
            let bytes = read_capped(&real, &name, max_bytes).await?;
            Ok(FileBytes { bytes, mime_type: file.mime_type.clone() })
        })
    }
}

/// Read the regular file at `path`, at most `max_bytes` of it.
async fn read_capped(path: &Path, name: &str, max_bytes: u64) -> Result<Vec<u8>, FileError> {
    let io = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => FileError::NotFound { name: name.to_owned() },
        _ => FileError::Io { name: name.to_owned(), message: e.to_string() },
    };
    let meta = tokio::fs::metadata(path).await.map_err(io)?;
    if !meta.is_file() {
        return Err(FileError::Denied { name: name.to_owned(), reason: "not a regular file".into() });
    }
    if meta.len() > max_bytes {
        return Err(FileError::TooLarge { name: name.to_owned(), limit: max_bytes });
    }
    // Read with a hard cap: the file may grow between the size check and the read.
    let handle = tokio::fs::File::open(path).await.map_err(io)?;
    let mut bytes = Vec::new();
    let mut limited = tokio::io::AsyncReadExt::take(handle, max_bytes.saturating_add(1));
    tokio::io::AsyncReadExt::read_to_end(&mut limited, &mut bytes).await.map_err(io)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > max_bytes {
        return Err(FileError::TooLarge { name: name.to_owned(), limit: max_bytes });
    }
    Ok(bytes)
}

/// Prefix of the references [`AttachedFiles`] gives out: `attached:<index>`.
#[cfg(feature = "files")]
const ATTACHED_PREFIX: &str = "attached:";

/// The local files of `graphrt run --file`, served by the references
/// [`attach`] gave them and nothing else: no other path of the machine can be
/// named through it.
#[cfg(feature = "files")]
#[derive(Clone, Debug, Default)]
pub struct AttachedFiles {
    paths: Vec<PathBuf>,
}

#[cfg(feature = "files")]
impl AttachedFiles {
    /// Whether no file was attached.
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    fn path_of(&self, reference: &str) -> Option<&Path> {
        let index: usize = reference.strip_prefix(ATTACHED_PREFIX)?.parse().ok()?;
        self.paths.get(index).map(PathBuf::as_path)
    }
}

#[cfg(feature = "files")]
impl FileResolver for AttachedFiles {
    fn read<'a>(&'a self, file: &'a File, max_bytes: u64) -> BoxFuture<'a, Result<FileBytes, FileError>> {
        Box::pin(async move {
            let path = match (&file.transfer, file.reference.as_deref()) {
                (FileTransfer::LocalFile, Some(reference)) => self.path_of(reference),
                _ => None,
            };
            let Some(path) = path else {
                return Err(FileError::Unsupported(file.name.clone()));
            };
            let bytes = read_capped(path, &file.name, max_bytes).await?;
            Ok(FileBytes { bytes, mime_type: file.mime_type.clone() })
        })
    }
}

/// Turn the paths of `graphrt run --file` into file values for `sys.files`
/// and the resolver that serves them.
///
/// Each file must exist and be a regular file. Its type comes from its first
/// bytes, as for a workspace upload (a HEIC photo is an image whatever it is
/// called). The value names the file and carries no path of the machine.
///
/// # Errors
/// A usage error naming the path when a file cannot be opened or is not a
/// regular file.
#[cfg(feature = "files")]
pub fn attach(paths: &[PathBuf]) -> Result<(Vec<File>, AttachedFiles), crate::error::CliError> {
    use std::io::Read;

    let mut files = Vec::with_capacity(paths.len());
    let mut attached = AttachedFiles::default();
    for (index, path) in paths.iter().enumerate() {
        let fail = |reason: String| crate::error::CliError::usage(format!("--file {}: {reason}", path.display()));
        let real = std::fs::canonicalize(path).map_err(|e| fail(e.to_string()))?;
        let meta = std::fs::metadata(&real).map_err(|e| fail(e.to_string()))?;
        if !meta.is_file() {
            return Err(fail("not a regular file".to_owned()));
        }
        let mut head = Vec::new();
        std::fs::File::open(&real)
            .and_then(|file| {
                file.take(u64::try_from(graphrt_files::SNIFF_BYTES).unwrap_or(u64::MAX)).read_to_end(&mut head)
            })
            .map_err(|e| fail(e.to_string()))?;
        let extension = real.extension().and_then(|e| e.to_str()).map(str::to_owned);
        let media = graphrt_files::sniff(&head, extension.as_deref());
        let name = real.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        files.push(File {
            marker: true,
            name,
            kind: media.file_kind(),
            transfer: FileTransfer::LocalFile,
            reference: Some(format!("{ATTACHED_PREFIX}{index}")),
            mime_type: Some(media.mime.to_owned()),
            size: Some(meta.len()),
            extension,
            ..File::default()
        });
        attached.paths.push(real);
    }
    Ok((files, attached))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_inside_root_and_blocks_traversal() {
        let dir = std::env::temp_dir().join(format!("graphrt-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"hello").unwrap();
        let resolver = LocalDirResolver::new(&dir);
        let ok = File {
            name: "a".into(),
            transfer: FileTransfer::LocalFile,
            reference: Some("a.txt".into()),
            ..File::default()
        };
        assert_eq!(resolver.read(&ok, 100).await.unwrap().bytes, b"hello");
        let evil = File { reference: Some("../etc/passwd".into()), ..ok.clone() };
        assert!(matches!(resolver.read(&evil, 100).await, Err(FileError::Denied { .. })));
        let abs = File { reference: Some("/etc/passwd".into()), ..ok.clone() };
        assert!(matches!(resolver.read(&abs, 100).await, Err(FileError::Denied { .. })));
        assert!(matches!(resolver.read(&ok, 2).await, Err(FileError::TooLarge { .. })));
        #[cfg(unix)]
        {
            let outside = std::env::temp_dir().join(format!("graphrt-outside-{}", std::process::id()));
            std::fs::write(&outside, b"secret").unwrap();
            std::os::unix::fs::symlink(&outside, dir.join("link.txt")).unwrap();
            let link = File { reference: Some("link.txt".into()), ..ok.clone() };
            assert!(matches!(resolver.read(&link, 100).await, Err(FileError::Denied { .. })));
            let _ = std::fs::remove_file(&outside);
        }
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let sub = File { reference: Some("sub".into()), ..ok.clone() };
        assert!(matches!(resolver.read(&sub, 100).await, Err(FileError::Denied { .. })));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "files")]
    #[tokio::test]
    async fn attached_files_are_typed_by_content_and_serve_only_themselves() {
        let dir = std::env::temp_dir().join(format!("graphrt-attach-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A HEIC photo saved with a misleading name, and a note.
        std::fs::write(dir.join("photo.bin"), b"\0\0\0\x18ftypheic\0\0\0\0mif1heic").unwrap();
        std::fs::write(dir.join("notes.md"), b"# notes").unwrap();
        let (files, attached) = attach(&[dir.join("photo.bin"), dir.join("notes.md")]).unwrap();
        assert_eq!(files[0].name, "photo.bin");
        assert_eq!(files[0].kind, graphrt_core::value::FileKind::Image);
        assert_eq!(files[0].mime_type.as_deref(), Some("image/heic"));
        assert_eq!(files[0].reference.as_deref(), Some("attached:0"));
        assert_eq!(files[1].mime_type.as_deref(), Some("text/markdown"));
        // No path of the machine in the value.
        let dir_name = dir.to_string_lossy();
        assert!(!serde_json::to_string(&files).unwrap().contains(dir_name.as_ref()));
        assert_eq!(attached.read(&files[1], 100).await.unwrap().bytes, b"# notes");
        assert!(matches!(attached.read(&files[1], 3).await, Err(FileError::TooLarge { .. })));
        // Another reference is not its business, whatever it names.
        for reference in ["attached:2", "attached:x", "notes.md", "../etc/passwd"] {
            let other = File { reference: Some(reference.into()), ..files[1].clone() };
            assert!(matches!(attached.read(&other, 100).await, Err(FileError::Unsupported(_))), "{reference}");
        }
        // A missing file or a directory is refused up front.
        assert!(attach(&[dir.join("missing.jpg")]).unwrap_err().to_string().contains("missing.jpg"));
        assert!(attach(std::slice::from_ref(&dir)).unwrap_err().to_string().contains("not a regular file"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
