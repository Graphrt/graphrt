//! Layer 1: the `.tar.gz` reader and the checks of the archive itself.
//!
//! The reader is strict like the one of the marketplace tooling it mirrors (`tar-archive.mjs`): one gzip
//! member, POSIX ustar headers with a valid checksum, plain octal numbers, PAX records with only a `path`,
//! only files and directories, no data after the end marker. It also holds every bound of [`Limits`] while it
//! inflates, so a hostile archive stops the read instead of filling memory. Nothing is extracted to disk.

use std::collections::BTreeMap;
use std::io::{BufRead, Read};

use flate2::bufread::GzDecoder;
use unicode_normalization::UnicodeNormalization;

use crate::finding::{Class, Finding};
use crate::options::Limits;

const BLOCK: usize = 512;

/// A regular file of the archive, with its path relative to the plugin directory.
#[derive(Clone, Debug)]
pub(crate) struct FileEntry {
    pub path: String,
    pub data: Vec<u8>,
}

/// What reading the archive produced.
#[derive(Debug, Default)]
pub(crate) struct Archive {
    /// Regular files, paths relative to `root`.
    pub files: Vec<FileEntry>,
    /// Bytes inflated.
    pub unpacked_bytes: u64,
    /// Entries seen (files and directories).
    pub entries: usize,
    /// Findings of the archive layer.
    pub findings: Vec<Finding>,
    /// The read stopped early: the rest of the archive was not looked at.
    pub aborted: bool,
}

/// Why the read stopped.
enum Stop {
    /// The read stopped for this reason.
    Finding(Finding),
    /// The read stopped and the finding is already recorded.
    Recorded,
}

fn block(code: &str, message: impl Into<String>) -> Stop {
    Stop::Finding(Finding::new(code, Class::Block, message))
}

fn malformed(message: impl Into<String>) -> Stop {
    block("archive.malformed", message)
}

/// Counts what the inflater yields and stops it at the bounds.
struct Bounded<R> {
    inner: R,
    produced: u64,
    max_total: u64,
    max_ratio_bytes: u64,
    floor: u64,
    exceeded: Option<Exceeded>,
}

#[derive(Clone, Copy, Debug)]
enum Exceeded {
    Total,
    Ratio,
}

impl<R: Read> Read for Bounded<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = self.inner.read(buffer)?;
        self.produced = self.produced.saturating_add(count as u64);
        if self.produced > self.max_total {
            self.exceeded = Some(Exceeded::Total);
            return Err(std::io::Error::other("archive unpacks to more than the limit"));
        }
        if self.produced > self.floor && self.produced > self.max_ratio_bytes {
            self.exceeded = Some(Exceeded::Ratio);
            return Err(std::io::Error::other("archive compresses more than the limit"));
        }
        Ok(count)
    }
}

/// Reads `bytes` as a plugin tarball.
pub(crate) fn read(bytes: &[u8], limits: &Limits) -> Archive {
    let mut archive = Archive::default();
    if bytes.len() as u64 > limits.max_archive_bytes {
        archive.findings.push(Finding::new(
            "archive.bomb",
            Class::Block,
            format!("the archive is {} bytes, more than the {} byte limit", bytes.len(), limits.max_archive_bytes),
        ));
        archive.aborted = true;
        return archive;
    }
    let mut input: &[u8] = bytes;
    let max_ratio_bytes = (bytes.len() as u64).saturating_mul(limits.max_ratio);
    let mut stream = Bounded {
        inner: GzDecoder::new(&mut input),
        produced: 0,
        max_total: limits.max_unpacked_bytes,
        max_ratio_bytes,
        floor: limits.ratio_floor_bytes,
        exceeded: None,
    };
    let outcome = read_tar(&mut stream, limits, &mut archive);
    archive.unpacked_bytes = stream.produced;
    let exceeded = stream.exceeded;
    drop(stream);
    let result = match outcome {
        Ok(()) => finish_gzip_stream(&mut input),
        Err(stop) => Err(stop),
    };
    if let Err(stop) = result {
        archive.aborted = true;
        archive.files.clear();
        let Stop::Finding(finding) = stop else { return archive };
        let finding = match (exceeded, finding.code.as_str()) {
            (Some(Exceeded::Total), _) => Finding::new(
                "archive.bomb",
                Class::Block,
                format!("the archive unpacks to more than {} bytes", limits.max_unpacked_bytes),
            ),
            (Some(Exceeded::Ratio), _) => Finding::new(
                "archive.bomb",
                Class::Block,
                format!("the archive compresses more than {}:1 (a decompression bomb)", limits.max_ratio),
            ),
            _ => finding,
        };
        archive.findings.push(finding);
    }
    archive
}

/// After the end marker: the rest of the gzip member must be zero padding, then nothing.
fn finish_gzip_stream(input: &mut &[u8]) -> Result<(), Stop> {
    if input.fill_buf().map(|rest| !rest.is_empty()).unwrap_or(false) {
        return Err(malformed("data after the gzip member (only one gzip member is allowed)"));
    }
    Ok(())
}

fn read_tar(stream: &mut impl Read, limits: &Limits, archive: &mut Archive) -> Result<(), Stop> {
    let mut header = [0_u8; BLOCK];
    let mut pax_path: Option<String> = None;
    let mut seen_paths: BTreeMap<String, bool> = BTreeMap::new();
    loop {
        if !read_block(stream, &mut header)? {
            return Err(malformed("tar data has no end-of-archive marker"));
        }
        if header.iter().all(|byte| *byte == 0) {
            return finish_after_end_marker(stream);
        }
        let parsed = parse_header(&header)?;
        archive.entries += 1;
        if archive.entries > limits.max_entries {
            return Err(block("archive.bomb", format!("the archive has more than {} entries", limits.max_entries)));
        }
        match parsed.kind {
            Kind::Link => {
                return link_entry(&parsed, archive, pax_path.take());
            }
            Kind::Pax => {
                if pax_path.is_some() {
                    return Err(malformed("two PAX headers in a row"));
                }
                if parsed.size > 64 * 1024 {
                    return Err(malformed("a PAX header larger than 64 KiB"));
                }
                let content = read_content(stream, parsed.size)?;
                pax_path = Some(parse_pax_path(&content)?);
            }
            Kind::File | Kind::Directory => {
                if parsed.size > limits.max_file_bytes {
                    return Err(block(
                        "archive.bomb",
                        format!(
                            "`{}` is {} bytes, more than the {} byte limit of one file",
                            parsed.path, parsed.size, limits.max_file_bytes
                        ),
                    ));
                }
                let raw_path = pax_path.take().unwrap_or_else(|| parsed.path.clone());
                let is_dir = parsed.kind == Kind::Directory;
                let path = if is_dir { raw_path.trim_end_matches('/').to_owned() } else { raw_path };
                check_path(&path, limits)?;
                let content = read_content(stream, parsed.size)?;
                register_path(&mut seen_paths, &path, is_dir)?;
                if !is_dir {
                    archive.files.push(FileEntry { path, data: content });
                }
            }
        }
    }
}

/// A link, device or FIFO is blocked outright, with the first one named. The rest of the archive is not read.
fn link_entry(parsed: &Header, archive: &mut Archive, pax_path: Option<String>) -> Result<(), Stop> {
    let path = pax_path.unwrap_or_else(|| parsed.path.clone());
    let what = match parsed.type_flag {
        b'1' => "a hard link",
        b'2' => "a symbolic link",
        b'3' => "a character device",
        b'4' => "a block device",
        _ => "a FIFO",
    };
    archive.findings.push(Finding::new(
        "archive.link",
        Class::Block,
        format!("`{path}` is {what}; only plain files and directories are accepted"),
    ));
    Err(Stop::Recorded)
}

fn finish_after_end_marker(stream: &mut impl Read) -> Result<(), Stop> {
    let mut block_bytes = [0_u8; BLOCK];
    if !read_block(stream, &mut block_bytes)? {
        return Err(malformed("tar data has no end-of-archive marker"));
    }
    if block_bytes.iter().any(|byte| *byte != 0) {
        return Err(malformed("data after the end-of-archive marker"));
    }
    // The rest of the stream (record padding) must be zeros to the end of the gzip member.
    let mut buffer = [0_u8; 8192];
    loop {
        let count = stream.read(&mut buffer).map_err(|error| io_stop(&error))?;
        if count == 0 {
            return Ok(());
        }
        if buffer.iter().take(count).any(|byte| *byte != 0) {
            return Err(malformed("data after the end-of-archive marker"));
        }
    }
}

fn io_stop(error: &std::io::Error) -> Stop {
    // The bounds produce an `other` error; the caller replaces it with the right finding.
    malformed(format!("gzip data is corrupt: {error}"))
}

/// Reads one 512 byte block. `Ok(false)` at a clean end of data.
fn read_block(stream: &mut impl Read, buffer: &mut [u8; BLOCK]) -> Result<bool, Stop> {
    let mut filled = 0;
    while filled < BLOCK {
        let Some(rest) = buffer.get_mut(filled..) else { break };
        let count = stream.read(rest).map_err(|error| io_stop(&error))?;
        if count == 0 {
            return if filled == 0 { Ok(false) } else { Err(malformed("tar data ends inside a block")) };
        }
        filled += count;
    }
    Ok(true)
}

/// Reads `size` bytes and the padding to the next block.
fn read_content(stream: &mut impl Read, size: u64) -> Result<Vec<u8>, Stop> {
    let size = usize::try_from(size).map_err(|_| malformed("an entry is too large"))?;
    let mut content = Vec::new();
    content.try_reserve_exact(size.min(1 << 20)).map_err(|_| malformed("out of memory"))?;
    let mut remaining = size;
    let mut chunk = vec![0_u8; 64 * 1024];
    while remaining > 0 {
        let want = remaining.min(chunk.len());
        let Some(slice) = chunk.get_mut(..want) else { break };
        let count = stream.read(slice).map_err(|error| io_stop(&error))?;
        if count == 0 {
            return Err(malformed("tar data ends inside an entry"));
        }
        content.extend_from_slice(slice.get(..count).unwrap_or(&[]));
        remaining -= count;
    }
    let padding = (BLOCK - size % BLOCK) % BLOCK;
    let mut skipped = [0_u8; BLOCK];
    let mut left = padding;
    while left > 0 {
        let Some(slice) = skipped.get_mut(..left) else { break };
        let count = stream.read(slice).map_err(|error| io_stop(&error))?;
        if count == 0 {
            return Err(malformed("tar data ends inside an entry"));
        }
        left -= count;
    }
    Ok(content)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    File,
    Directory,
    Pax,
    Link,
}

struct Header {
    path: String,
    kind: Kind,
    type_flag: u8,
    size: u64,
}

fn field(header: &[u8; BLOCK], start: usize, len: usize) -> &[u8] {
    header.get(start..start + len).unwrap_or(&[])
}

fn nul_terminated(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().position(|byte| *byte == 0).unwrap_or(bytes.len());
    bytes.get(..end).unwrap_or(&[])
}

fn octal(bytes: &[u8], label: &str) -> Result<u64, Stop> {
    let digits_end = bytes.iter().position(|byte| !(b'0'..=b'7').contains(byte)).unwrap_or(bytes.len());
    let (digits, rest) = bytes.split_at(digits_end);
    if digits.is_empty() || rest.iter().any(|byte| *byte != b' ' && *byte != 0) {
        return Err(malformed(format!("the {label} field of a tar header is not octal")));
    }
    let mut value: u64 = 0;
    for digit in digits {
        value = value
            .checked_mul(8)
            .and_then(|shifted| shifted.checked_add(u64::from(digit - b'0')))
            .ok_or_else(|| malformed(format!("the {label} field of a tar header overflows")))?;
    }
    Ok(value)
}

fn parse_header(header: &[u8; BLOCK]) -> Result<Header, Stop> {
    let checksum_field = field(header, 148, 8);
    let stored = {
        let trimmed: Vec<u8> = checksum_field.iter().copied().skip_while(|byte| *byte == b' ').collect();
        octal(&trimmed, "checksum")?
    };
    let computed: u64 = header
        .iter()
        .enumerate()
        .map(|(index, byte)| if (148..156).contains(&index) { 0x20 } else { u64::from(*byte) })
        .sum();
    if stored != computed {
        return Err(malformed("a tar header has a bad checksum"));
    }
    if field(header, 257, 6) != b"ustar\0" || field(header, 263, 2) != b"00" {
        return Err(malformed("a tar header is not POSIX ustar"));
    }
    let name = utf8(nul_terminated(field(header, 0, 100)), "a tar header name")?;
    let prefix = utf8(nul_terminated(field(header, 345, 155)), "a tar header prefix")?;
    let path = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
    let type_flag = field(header, 156, 1).first().copied().unwrap_or(0);
    let kind = match type_flag {
        0 | b'0' => Kind::File,
        b'5' => Kind::Directory,
        b'x' => Kind::Pax,
        b'1'..=b'4' | b'6' => Kind::Link,
        other => {
            return Err(malformed(format!(
                "`{path}` has the unsupported tar entry type `{}` (only files and directories)",
                char::from(other).escape_default()
            )));
        }
    };
    let size = octal(field(header, 124, 12), "size")?;
    octal(field(header, 100, 8), "mode")?;
    if kind != Kind::Link && !nul_terminated(field(header, 157, 100)).is_empty() {
        return Err(malformed(format!("`{path}` has a link name")));
    }
    if kind == Kind::Directory && size != 0 {
        return Err(malformed(format!("the directory `{path}` has a size")));
    }
    Ok(Header { path, kind, type_flag, size })
}

fn utf8(bytes: &[u8], label: &str) -> Result<String, Stop> {
    String::from_utf8(bytes.to_vec()).map_err(|_| {
        Stop::Finding(Finding::new("archive.path_escape", Class::Block, format!("{label} is not valid UTF-8")))
    })
}

fn parse_pax_path(content: &[u8]) -> Result<String, Stop> {
    let mut path: Option<String> = None;
    let mut offset = 0;
    while offset < content.len() {
        let rest = content.get(offset..).unwrap_or(&[]);
        let space = rest.iter().position(|byte| *byte == b' ').ok_or_else(|| malformed("malformed PAX record"))?;
        let length_text =
            std::str::from_utf8(rest.get(..space).unwrap_or(&[])).map_err(|_| malformed("malformed PAX record"))?;
        let length: usize = match length_text.parse() {
            Ok(length) if (1..=999_999_999).contains(&length) && !length_text.starts_with('0') => length,
            _ => return Err(malformed("malformed PAX record (bad length)")),
        };
        let record = rest.get(..length).ok_or_else(|| malformed("malformed PAX record (bad length)"))?;
        if length <= space + 1 || record.last() != Some(&b'\n') {
            return Err(malformed("malformed PAX record (bad length)"));
        }
        let body = record.get(space + 1..length - 1).unwrap_or(&[]);
        if body.contains(&0) {
            return Err(malformed("a PAX record holds a NUL byte"));
        }
        let equals = body.iter().position(|byte| *byte == b'=').filter(|index| *index > 0);
        let Some(equals) = equals else { return Err(malformed("malformed PAX record (no key)")) };
        let key = utf8(body.get(..equals).unwrap_or(&[]), "a PAX key")?;
        if key != "path" {
            return Err(malformed(format!("the PAX key `{key}` is not allowed (only path)")));
        }
        if path.is_some() {
            return Err(malformed("a PAX record repeats the key `path`"));
        }
        path = Some(utf8(body.get(equals + 1..).unwrap_or(&[]), "a PAX value")?);
        offset += length;
    }
    path.ok_or_else(|| malformed("malformed PAX record (no path)"))
}

/// A path that could escape the extraction directory or is ambiguous (`assertSafeArchivePath`), plus the bounds.
fn check_path(path: &str, limits: &Limits) -> Result<(), Stop> {
    let escape = |why: &str| {
        Stop::Finding(Finding::new(
            "archive.path_escape",
            Class::Block,
            format!("the archive path {path:?} is unsafe ({why})"),
        ))
    };
    if path.len() > limits.max_path_bytes {
        return Err(block("archive.bomb", format!("an archive path is longer than {} bytes", limits.max_path_bytes)));
    }
    if path.starts_with('/') {
        return Err(escape("absolute"));
    }
    let segments: Vec<&str> = path.split('/').collect();
    if segments.iter().any(|segment| matches!(*segment, "" | "." | "..")) {
        return Err(escape("empty, `.` or `..` segment"));
    }
    if path.chars().any(|ch| crate::manifest::unsafe_text_char(ch) || ch == '\\' || ch == '\u{fffd}') {
        return Err(escape("control, bidi or zero width characters, or backslashes"));
    }
    for segment in &segments {
        if let Some(why) = windows_trouble(segment) {
            return Err(escape(why));
        }
    }
    if let Some(first) = segments.first()
        && first.len() == 2
        && first.ends_with(':')
        && first.chars().next().is_some_and(|ch| ch.is_ascii_alphabetic())
    {
        return Err(escape("a Windows drive"));
    }
    if segments.len() > limits.max_depth {
        return Err(block("archive.bomb", format!("`{path}` is deeper than {} directories", limits.max_depth)));
    }
    Ok(())
}

/// A name that means something else, or a different file, on Windows: a colon (an alternate data stream), a
/// trailing dot or space (dropped by Windows), a reserved device name, characters it cannot store.
fn windows_trouble(segment: &str) -> Option<&'static str> {
    if segment.contains([':', '*', '?', '"', '<', '>', '|']) {
        return Some("a character Windows cannot store in a file name or uses for streams");
    }
    if segment.ends_with('.') || segment.ends_with(' ') {
        return Some("a name that ends in a dot or a space, which Windows drops");
    }
    let stem = segment.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|ch: char| ch.is_ascii_digit() && ch != '0'));
    reserved.then_some("a reserved Windows device name")
}

/// What a case insensitive, normalising file system (APFS, NTFS) makes of a path: compatibility normalisation
/// and lower case, so `café` written two ways, `ＡＢＣ` and `abc` are one path.
fn fold_path(path: &str) -> String {
    path.nfkc().collect::<String>().to_lowercase().nfkc().collect()
}

/// Two paths a case insensitive file system would treat as one are duplicates, and a file cannot hold a path.
fn register_path(seen: &mut BTreeMap<String, bool>, path: &str, is_dir: bool) -> Result<(), Stop> {
    let folded = fold_path(path);
    let duplicate =
        |what: &str| Stop::Finding(Finding::new("archive.duplicate", Class::Block, format!("`{path}` {what}")));
    if seen.contains_key(&folded) {
        return Err(duplicate("appears twice (or differs from another path only in case)"));
    }
    let mut ancestor = String::new();
    for segment in folded.split('/') {
        if !ancestor.is_empty() && seen.get(&ancestor) == Some(&false) {
            return Err(duplicate(&format!("is inside the file `{ancestor}`")));
        }
        if !ancestor.is_empty() {
            ancestor.push('/');
        }
        ancestor.push_str(segment);
    }
    // A file that comes after entries inside it: `a/b.js` and then `a`.
    if !is_dir
        && let Some((existing, _)) = seen.range(format!("{folded}/")..).next()
        && existing.starts_with(&format!("{folded}/"))
    {
        return Err(duplicate(&format!("is a file but `{existing}` is inside it")));
    }
    seen.insert(folded, is_dir);
    Ok(())
}
