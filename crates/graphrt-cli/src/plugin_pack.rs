//! Packs a plugin folder into the tarball `graphrt plugin publish` uploads and `graphrt plugin check` scans: the
//! files git tracks (every file when the folder is not in a git repository), without `node_modules` and dotfiles,
//! under one top level `<name>/` directory, as a deterministic `.tar.gz`.

use std::io::Write;
use std::path::Path;

use crate::error::CliError;

pub(crate) const BLOCK: usize = 512;

/// A packed folder.
#[derive(Debug)]
pub(crate) struct PackedDir {
    /// Files packed (`plugin publish` prints it, `plugin check` reads the count from the report).
    #[cfg_attr(not(feature = "plugin-publish"), allow(dead_code))]
    pub files: usize,
    pub bytes: Vec<u8>,
}

/// Packs `dir` under the directory `name/`.
///
/// # Errors
/// A usage error when the folder holds no files or a path is too long, a failure when compressing fails.
pub(crate) fn pack_dir(dir: &Path, name: &str) -> Result<PackedDir, CliError> {
    let mut paths = tracked_files(dir)?;
    paths.retain(|path| {
        let segments: Vec<&str> = path.split('/').collect();
        segments.first() != Some(&"node_modules") && !segments.iter().any(|segment| segment.starts_with('.'))
    });
    paths.sort();
    paths.dedup();
    if paths.is_empty() {
        return Err(CliError::usage(format!("{}: no files to pack", crate::terminal_text::path(dir))));
    }
    let mut tar = Vec::new();
    let mut directories = std::collections::BTreeSet::new();
    write_header(&mut tar, &format!("{name}/"), 0, true, false)?;
    for path in &paths {
        let mut parent = String::new();
        let segments: Vec<&str> = path.split('/').collect();
        for segment in segments.iter().take(segments.len().saturating_sub(1)) {
            parent.push_str(segment);
            parent.push('/');
            if directories.insert(parent.clone()) {
                write_header(&mut tar, &format!("{name}/{parent}"), 0, true, false)?;
            }
        }
        let full = dir.join(path);
        let content = std::fs::read(&full).map_err(|error| {
            CliError::usage(format!("{}: {}", crate::terminal_text::path(&full), crate::terminal_text::message(&error)))
        })?;
        let executable = is_executable(&full);
        write_header(&mut tar, &format!("{name}/{path}"), content.len(), false, executable)?;
        tar.extend_from_slice(&content);
        tar.resize(tar.len().div_ceil(BLOCK) * BLOCK, 0);
    }
    tar.extend_from_slice(&[0u8; 2 * BLOCK]);
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(&tar).map_err(|error| CliError::failed(crate::terminal_text::message(&error)))?;
    let bytes = encoder.finish().map_err(|error| CliError::failed(crate::terminal_text::message(&error)))?;
    Ok(PackedDir { files: paths.len(), bytes })
}

/// The files git tracks in `dir` (relative, `/`-separated), or every file when `dir` is not in a git repository.
fn tracked_files(dir: &Path) -> Result<Vec<String>, CliError> {
    let git = std::process::Command::new("git").args(["ls-files", "-z", "--", "."]).current_dir(dir).output();
    if let Ok(output) = git
        && output.status.success()
    {
        {
            let listed: Vec<String> = String::from_utf8_lossy(&output.stdout)
                .split('\0')
                .filter(|path| !path.is_empty())
                .map(str::to_owned)
                .collect();
            if !listed.is_empty() {
                return Ok(listed);
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, dir, &mut files)?;
    Ok(files)
}

fn walk(root: &Path, dir: &Path, files: &mut Vec<String>) -> Result<(), CliError> {
    let entries = std::fs::read_dir(dir).map_err(|error| {
        CliError::usage(format!("{}: {}", crate::terminal_text::path(dir), crate::terminal_text::message(&error)))
    })?;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        let kind = entry.file_type().map_err(|error| CliError::usage(crate::terminal_text::message(&error)))?;
        if kind.is_dir() {
            walk(root, &path, files)?;
        } else if kind.is_file() {
            let relative =
                path.strip_prefix(root).map_err(|error| CliError::failed(crate::terminal_text::message(&error)))?;
            files.push(
                relative
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/"),
            );
        }
    }
    Ok(())
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).map(|metadata| metadata.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> bool {
    false
}

/// One ustar header (fixed owner and time, so packing twice gives the same bytes).
fn write_header(tar: &mut Vec<u8>, path: &str, size: usize, directory: bool, executable: bool) -> Result<(), CliError> {
    let mut header = [0u8; BLOCK];
    let (prefix, name) = split_path(path)?;
    put(&mut header, 0, name.as_bytes());
    let mode = if directory || executable { "0000755" } else { "0000644" };
    header[100..107].copy_from_slice(mode.as_bytes());
    header[108..115].copy_from_slice(b"0000000");
    header[116..123].copy_from_slice(b"0000000");
    header[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
    header[136..147].copy_from_slice(b"00000000000");
    header[148..156].copy_from_slice(b"        ");
    header[156] = if directory { b'5' } else { b'0' };
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    put(&mut header, 345, prefix.as_bytes());
    let checksum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
    header[148..154].copy_from_slice(format!("{checksum:06o}").as_bytes());
    header[154] = 0;
    tar.extend_from_slice(&header);
    Ok(())
}

/// ustar keeps paths up to 100 bytes in `name`, longer ones split at a `/` into `prefix` (155) and `name`.
fn split_path(path: &str) -> Result<(&str, &str), CliError> {
    if path.len() <= 100 {
        return Ok(("", path));
    }
    let bytes = path.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'/' && index <= 155 && path.len() - index - 1 <= 100 && index > 0 {
            return Ok((&path[..index], &path[index + 1..]));
        }
    }
    Err(CliError::usage(format!("the path `{}` is too long to pack", crate::terminal_text::clean(path))))
}

/// Copies `bytes` into `header` at `offset` (split_path keeps them within their fields).
fn put(header: &mut [u8; BLOCK], offset: usize, bytes: &[u8]) {
    if let Some(target) = header.get_mut(offset..offset + bytes.len()) {
        target.copy_from_slice(bytes);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn long_paths_split_into_prefix_and_name() {
        let long = format!("acme-crm/{}/file.mjs", "d".repeat(120));
        let (prefix, name) = split_path(&long).unwrap();
        assert_eq!(format!("{prefix}/{name}"), long);
        assert!(name.len() <= 100 && prefix.len() <= 155);
        assert!(split_path(&"x".repeat(300)).is_err());
    }
}
