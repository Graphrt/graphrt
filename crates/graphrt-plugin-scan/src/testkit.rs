//! Builds `.tar.gz` archives in memory for tests, the corpus and the benchmark. Not part of the scanner.
//!
//! The writer does not validate anything on purpose: it can write a `..` path, a symlink or a header with a
//! bad checksum, which is what the scanner has to cope with. Content is compressed as it is written, so a
//! "gigabyte of zeros" does not take a gigabyte of memory.

use std::io::Write;

use flate2::Compression;
use flate2::write::GzEncoder;

const BLOCK: usize = 512;

/// What an entry holds.
#[derive(Clone, Debug)]
pub enum Content {
    /// These bytes.
    Bytes(Vec<u8>),
    /// `count` copies of `byte`.
    Repeat { byte: u8, count: u64 },
}

impl From<&str> for Content {
    fn from(text: &str) -> Self {
        Self::Bytes(text.as_bytes().to_vec())
    }
}

impl From<&[u8]> for Content {
    fn from(bytes: &[u8]) -> Self {
        Self::Bytes(bytes.to_vec())
    }
}

impl Content {
    fn len(&self) -> u64 {
        match self {
            Self::Bytes(bytes) => bytes.len() as u64,
            Self::Repeat { count, .. } => *count,
        }
    }
}

/// The kind of a tar entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Directory,
    Symlink,
    Hardlink,
    Fifo,
    /// Any type flag byte.
    Other(u8),
}

/// One entry to write.
#[derive(Clone, Debug)]
pub struct Entry {
    pub path: String,
    pub kind: Kind,
    pub content: Content,
    /// The link target of a symlink or hardlink.
    pub link: String,
}

impl Entry {
    /// A regular file.
    pub fn file(path: &str, content: impl Into<Content>) -> Self {
        Self { path: path.to_owned(), kind: Kind::File, content: content.into(), link: String::new() }
    }

    /// A directory.
    #[must_use]
    pub fn dir(path: &str) -> Self {
        Self {
            path: format!("{}/", path.trim_end_matches('/')),
            kind: Kind::Directory,
            content: Content::Bytes(Vec::new()),
            link: String::new(),
        }
    }

    /// A link of the given kind.
    #[must_use]
    pub fn link(path: &str, kind: Kind, target: &str) -> Self {
        Self { path: path.to_owned(), kind, content: Content::Bytes(Vec::new()), link: target.to_owned() }
    }
}

/// How to write the archive.
#[derive(Clone, Debug, Default)]
pub struct Style {
    /// Write a bad header checksum for the entry with this index.
    pub bad_checksum_at: Option<usize>,
    /// Bytes to add after the end-of-archive marker, inside the gzip member.
    pub trailing_bytes: Vec<u8>,
    /// A second gzip member appended after the first.
    pub second_member: bool,
    /// Garbage appended after the gzip member.
    pub garbage_after: Vec<u8>,
    /// Leave out the end-of-archive marker.
    pub no_end_marker: bool,
}

/// Writes `entries` as a `.tar.gz`.
#[must_use]
pub fn tar_gz(entries: &[Entry]) -> Vec<u8> {
    tar_gz_styled(entries, &Style::default())
}

/// Writes `entries` as a `.tar.gz` in the given style.
#[must_use]
pub fn tar_gz_styled(entries: &[Entry], style: &Style) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    for (index, entry) in entries.iter().enumerate() {
        write_entry(&mut encoder, entry, style.bad_checksum_at == Some(index));
    }
    if !style.no_end_marker {
        let _ = encoder.write_all(&[0_u8; BLOCK * 2]);
    }
    let _ = encoder.write_all(&style.trailing_bytes);
    let mut bytes = encoder.finish().unwrap_or_default();
    if style.second_member {
        let mut second = GzEncoder::new(Vec::new(), Compression::fast());
        let _ = second.write_all(&[0_u8; BLOCK * 2]);
        bytes.extend(second.finish().unwrap_or_default());
    }
    bytes.extend_from_slice(&style.garbage_after);
    bytes
}

/// A plugin archive: `files` under the directory `name/`, with the directory entry first.
#[must_use]
pub fn plugin_archive(name: &str, files: &[(&str, &str)]) -> Vec<u8> {
    let mut entries = vec![Entry::dir(name)];
    entries.extend(files.iter().map(|(path, text)| Entry::file(&format!("{name}/{path}"), *text)));
    tar_gz(&entries)
}

/// A manifest that passes the community rules, for `name`, with `permissions` merged in as given.
#[must_use]
pub fn base_manifest(name: &str) -> serde_json::Value {
    serde_json::json!({
        "name": name,
        "version": "1.0.0",
        "description": "A test plugin",
        "runtime": "process",
        "command": "node",
        "args": ["plugin.mjs"],
        "permissions": {"network": false, "secrets": false, "env": []},
        "nodes": [{"kind": format!("{name}.hello"), "title": "Hello", "description": "Says hello"}]
    })
}

/// The entrypoint of [`base_manifest`].
pub const BASE_PLUGIN_SOURCE: &str = "export function run(input) {\n  return { greeting: `hello ${input.name}` };\n}\n";

fn write_entry(out: &mut impl Write, entry: &Entry, bad_checksum: bool) {
    let long_path = entry.path.len() > 100 && split_ustar(&entry.path).is_none();
    if long_path {
        let record = pax_record("path", &entry.path);
        let _ = out.write_all(&header("PaxHeader", "", record.len() as u64, b'x', "", false));
        let _ = out.write_all(&record);
        let _ = out.write_all(&vec![0_u8; padding(record.len() as u64)]);
    }
    let type_flag = match entry.kind {
        Kind::File => b'0',
        Kind::Directory => b'5',
        Kind::Symlink => b'2',
        Kind::Hardlink => b'1',
        Kind::Fifo => b'6',
        Kind::Other(flag) => flag,
    };
    let (prefix, name) = if long_path {
        (String::new(), entry.path.chars().rev().take(100).collect::<Vec<_>>().into_iter().rev().collect())
    } else {
        split_ustar(&entry.path).unwrap_or_else(|| (String::new(), entry.path.clone()))
    };
    let size = if matches!(entry.kind, Kind::File | Kind::Other(b'0' | 0)) { entry.content.len() } else { 0 };
    let _ = out.write_all(&header(&name, &prefix, size, type_flag, &entry.link, bad_checksum));
    if size > 0 {
        match &entry.content {
            Content::Bytes(bytes) => {
                let _ = out.write_all(bytes);
            }
            Content::Repeat { byte, count } => {
                let chunk = vec![*byte; 1 << 20];
                let mut left = *count;
                while left > 0 {
                    let take = usize::try_from(left.min(chunk.len() as u64)).unwrap_or(chunk.len());
                    let _ = out.write_all(chunk.get(..take).unwrap_or(&[]));
                    left -= take as u64;
                }
            }
        }
        let _ = out.write_all(&vec![0_u8; padding(size)]);
    }
}

fn padding(size: u64) -> usize {
    (BLOCK - usize::try_from(size % BLOCK as u64).unwrap_or(0)) % BLOCK
}

fn split_ustar(path: &str) -> Option<(String, String)> {
    if path.len() <= 100 {
        return Some((String::new(), path.to_owned()));
    }
    for (index, _) in path.match_indices('/') {
        let (prefix, name) = (path.get(..index)?, path.get(index + 1..)?);
        if prefix.len() <= 155 && !name.is_empty() && name.len() <= 100 {
            return Some((prefix.to_owned(), name.to_owned()));
        }
    }
    None
}

fn pax_record(key: &str, value: &str) -> Vec<u8> {
    let body = format!(" {key}={value}\n");
    let mut length = body.len() + 1;
    while length.to_string().len() + body.len() != length {
        length = length.to_string().len() + body.len();
    }
    format!("{length}{body}").into_bytes()
}

fn header(name: &str, prefix: &str, size: u64, type_flag: u8, link: &str, bad_checksum: bool) -> [u8; BLOCK] {
    let mut block = [0_u8; BLOCK];
    put(&mut block, 0, 100, name.as_bytes());
    put(&mut block, 100, 8, format!("{:07o}\0", 0o644).as_bytes());
    put(&mut block, 108, 8, b"0000000\0");
    put(&mut block, 116, 8, b"0000000\0");
    put(&mut block, 124, 12, format!("{size:011o}\0").as_bytes());
    put(&mut block, 136, 12, b"00000000000\0");
    put(&mut block, 148, 8, b"        ");
    put(&mut block, 156, 1, &[type_flag]);
    put(&mut block, 157, 100, link.as_bytes());
    put(&mut block, 257, 6, b"ustar\0");
    put(&mut block, 263, 2, b"00");
    put(&mut block, 345, 155, prefix.as_bytes());
    let sum: u64 = block.iter().map(|byte| u64::from(*byte)).sum();
    let sum = if bad_checksum { sum + 1 } else { sum };
    put(&mut block, 148, 8, format!("{sum:06o}\0 ").as_bytes());
    block
}

fn put(block: &mut [u8; BLOCK], start: usize, len: usize, bytes: &[u8]) {
    let take = bytes.len().min(len);
    if let (Some(target), Some(source)) = (block.get_mut(start..start + take), bytes.get(..take)) {
        target.copy_from_slice(source);
    }
}
