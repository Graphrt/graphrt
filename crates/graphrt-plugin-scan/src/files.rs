//! Layer 1, per file: names and contents that have no place in a plugin archive.
//!
//! Binary code is found by its first bytes, not by its extension: a PE file named `data.json` is still a PE
//! file. The extension adds to it for formats a plugin can never need (`.node`, `.so`, `.dll`, `.wasm`).

use crate::finding::{Class, Finding};
use crate::secret::entropy;

const FORBIDDEN_DIRS: [&str; 5] = [".git", ".ssh", ".aws", ".gnupg", ".svn"];
const FORBIDDEN_NAMES: [&str; 8] =
    [".npmrc", ".netrc", ".pypirc", ".dockercfg", "id_rsa", "id_ed25519", "id_ecdsa", ".htpasswd"];
const FORBIDDEN_EXTENSIONS: [&str; 5] = ["pem", "key", "p12", "pfx", "keystore"];
const BINARY_EXTENSIONS: [&str; 10] = ["node", "so", "dll", "dylib", "exe", "wasm", "jar", "class", "bin", "a"];
const ENV_TEMPLATES: [&str; 4] = [".env.example", ".env.sample", ".env.template", ".env.dist"];
const PACKED_MIN_BYTES: usize = 200 * 1024;
const PACKED_LINE_BYTES: usize = 20_000;
const PACKED_ENTROPY: f64 = 5.7;
const PACKED_EXTENSIONS: [&str; 6] = ["js", "mjs", "cjs", "ts", "html", "txt"];
const LOCKFILES: [&str; 4] = ["package-lock.json", "npm-shrinkwrap.json", "yarn.lock", "pnpm-lock.yaml"];

/// Extensions of files Node (or its type stripping) runs as code.
pub(crate) const SOURCE_EXTENSIONS: [&str; 8] = ["js", "mjs", "cjs", "ts", "mts", "cts", "jsx", "tsx"];
/// Data the runtime does not run, of which the scan checks the form. A file that is not what its name says is a
/// finding, so a script cannot sit under a data name unseen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Inert {
    /// JSON: must parse.
    Json,
    /// An image, a font or a PDF: must start with its magic bytes.
    Media,
    /// Text of a known kind: must be UTF-8 without NUL bytes.
    Text,
    /// A zip based document (a template): must start as a zip.
    Zip,
}

const MEDIA_EXTENSIONS: [&str; 14] =
    ["png", "jpg", "jpeg", "gif", "webp", "ico", "bmp", "avif", "pdf", "woff", "woff2", "ttf", "otf", "eot"];
const TEXT_EXTENSIONS: [&str; 19] = [
    "md", "markdown", "txt", "html", "htm", "css", "svg", "csv", "tsv", "xml", "yaml", "yml", "toml", "ini", "log",
    "map", "lock", "license", "rst",
];
const DATA_NAMES: [&str; 9] =
    ["license", "licence", "readme", "notice", "changelog", "authors", "contributing", "codeowners", "copying"];
const ARCHIVE_EXTENSIONS: [&str; 9] = ["gz", "tgz", "zip", "tar", "bz2", "xz", "zst", "7z", "rar"];
const INFLATE_LIMIT: u64 = 2 * 1024 * 1024;

/// What a file is to the runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// JavaScript (or TypeScript) that Node runs.
    Source,
    /// Data of a kind the scan can check.
    Data(Inert),
    /// Something the scan does not know how to read: no extension, a script of another language.
    Unclassified,
}

/// Classifies a file by its name.
pub(crate) fn kind(path: &str) -> Kind {
    let ext = extension(path);
    if SOURCE_EXTENSIONS.contains(&ext.as_str()) {
        return Kind::Source;
    }
    if ext == "json" {
        return Kind::Data(Inert::Json);
    }
    if MEDIA_EXTENSIONS.contains(&ext.as_str()) {
        return Kind::Data(Inert::Media);
    }
    if matches!(ext.as_str(), "docx" | "xlsx" | "pptx") {
        return Kind::Data(Inert::Zip);
    }
    if TEXT_EXTENSIONS.contains(&ext.as_str()) {
        return Kind::Data(Inert::Text);
    }
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    let stem = name.split('.').next().unwrap_or("");
    if ext.is_empty() && DATA_NAMES.contains(&stem) {
        return Kind::Data(Inert::Text);
    }
    Kind::Unclassified
}

/// Whether the content is what the kind of data says it is.
pub(crate) fn inert_ok(inert: Inert, ext: &str, data: &[u8], max_json: u64) -> bool {
    match inert {
        Inert::Json => data.len() as u64 <= max_json && serde_json::from_slice::<serde::de::IgnoredAny>(data).is_ok(),
        Inert::Text => !data.contains(&0) && std::str::from_utf8(data).is_ok(),
        Inert::Zip => data.starts_with(b"PK\x03\x04"),
        Inert::Media => media_magic(ext, data),
    }
}

fn media_magic(ext: &str, data: &[u8]) -> bool {
    let at = |from: usize, to: usize| data.get(from..to).unwrap_or(&[]);
    match ext {
        "png" => data.starts_with(&[0x89, b'P', b'N', b'G']),
        "jpg" | "jpeg" => data.starts_with(&[0xff, 0xd8, 0xff]),
        "gif" => data.starts_with(b"GIF8"),
        "webp" => data.starts_with(b"RIFF") && at(8, 12) == b"WEBP",
        "ico" => data.starts_with(&[0, 0, 1, 0]) || data.starts_with(&[0, 0, 2, 0]),
        "bmp" => data.starts_with(b"BM"),
        "avif" => at(4, 8) == b"ftyp",
        "pdf" => data.starts_with(b"%PDF"),
        "woff" => data.starts_with(b"wOFF"),
        "woff2" => data.starts_with(b"wOF2"),
        "ttf" => data.starts_with(&[0, 1, 0, 0]) || data.starts_with(b"true") || data.starts_with(b"ttcf"),
        "otf" => data.starts_with(b"OTTO"),
        "eot" => at(34, 36) == [0x4c, 0x50],
        _ => false,
    }
}

/// The lower case extension of a path, without the dot.
pub(crate) fn extension(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').map_or(String::new(), |(_, ext)| ext.to_ascii_lowercase())
}

/// The kind of binary a file starts as, if it does.
pub(crate) fn binary_kind(data: &[u8]) -> Option<&'static str> {
    let head = data.get(..4).unwrap_or(&[]);
    match head {
        [0x7f, b'E', b'L', b'F'] => Some("an ELF executable or library"),
        [0xfe, 0xed, 0xfa, 0xce | 0xcf] | [0xce | 0xcf, 0xfa, 0xed, 0xfe] => Some("a Mach-O executable"),
        [0xca, 0xfe, 0xba, 0xbe] | [0xbe, 0xba, 0xfe, 0xca] => Some("a Java class or universal Mach-O binary"),
        [0, b'a', b's', b'm'] => Some("a WebAssembly module"),
        [b'M', b'Z', ..] if is_pe(data) => Some("a Windows executable"),
        _ => None,
    }
}

fn is_pe(data: &[u8]) -> bool {
    let offset = data.get(0x3c..0x40).and_then(|bytes| <[u8; 4]>::try_from(bytes).ok()).map(u32::from_le_bytes);
    let signed = offset
        .and_then(|offset| usize::try_from(offset).ok())
        .is_some_and(|offset| data.get(offset..offset + 4) == Some(b"PE\0\0"));
    signed || contains(data.get(..512).unwrap_or(data), b"This program cannot be run in DOS mode")
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}

/// Checks one file. `in_dependencies` is true under `node_modules`.
pub(crate) fn check(path: &str, data: &[u8], in_dependencies: bool, findings: &mut Vec<Finding>) {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = extension(path);
    if !in_dependencies {
        forbidden(path, name, &ext, findings);
    }
    let by_content = binary_kind(data);
    if by_content.is_some() || BINARY_EXTENSIONS.contains(&ext.as_str()) {
        let what = by_content.map_or_else(|| format!("a `.{ext}` file"), str::to_owned);
        findings.push(
            Finding::new(
                "file.binary",
                Class::Block,
                format!("`{path}` is {what}; plugins are built from source, no binaries"),
            )
            .at(path, None),
        );
        return;
    }
    type_mismatch(path, &ext, data, findings);
    packed(path, name, &ext, data, findings);
    nested_archive(path, &ext, data, findings);
}

fn forbidden(path: &str, name: &str, ext: &str, findings: &mut Vec<Finding>) {
    let in_forbidden_dir = path.split('/').any(|segment| FORBIDDEN_DIRS.contains(&segment));
    let env_file = (name == ".env" || name.starts_with(".env.")) && !ENV_TEMPLATES.contains(&name);
    if in_forbidden_dir || env_file || FORBIDDEN_NAMES.contains(&name) || FORBIDDEN_EXTENSIONS.contains(&ext) {
        findings.push(
            Finding::new(
                "file.forbidden",
                Class::Block,
                format!("`{path}` is a file that holds credentials or repository data"),
            )
            .at(path, None),
        );
    }
}

fn first_non_space(data: &[u8]) -> Option<u8> {
    data.iter().copied().find(|byte| !byte.is_ascii_whitespace() && *byte != 0xef && *byte != 0xbb && *byte != 0xbf)
}

/// An archive inside the archive cannot be read by the rules. A gzip file is inflated (to a bound) and looked at for
/// executables, other formats are reported.
fn nested_archive(path: &str, ext: &str, data: &[u8], findings: &mut Vec<Finding>) {
    let gzip = data.starts_with(&[0x1f, 0x8b]);
    let other = data.starts_with(b"PK\x03\x04")
        || data.starts_with(b"BZh")
        || data.starts_with(&[0xfd, b'7', b'z', b'X', b'Z'])
        || data.starts_with(&[b'7', b'z', 0xbc, 0xaf])
        || data.starts_with(b"Rar!")
        || data.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]);
    if !(gzip || other || ARCHIVE_EXTENSIONS.contains(&ext))
        || matches!(ext, "png" | "jpg" | "jpeg" | "gif" | "webp" | "ico")
    {
        return;
    }
    if gzip {
        use std::io::Read;
        let mut inflated = Vec::new();
        let mut decoder = flate2::read::GzDecoder::new(data).take(INFLATE_LIMIT);
        if decoder.read_to_end(&mut inflated).is_ok()
            && let Some(kind) = binary_kind(&inflated)
        {
            findings.push(
                Finding::new("file.binary", Class::Block, format!("`{path}` is a gzip file that holds {kind}"))
                    .at(path, None),
            );
            return;
        }
    }
    findings.push(
        Finding::new(
            "file.nested_archive",
            Class::Review,
            format!("`{path}` is an archive inside the archive, its content is not read by the scan"),
        )
        .at(path, None),
    );
}

fn type_mismatch(path: &str, ext: &str, data: &[u8], findings: &mut Vec<Finding>) {
    let mut report = |why: &str| {
        findings.push(Finding::new("file.type_mismatch", Class::Review, format!("`{path}` {why}")).at(path, None));
    };
    match ext {
        "json" => {
            let head = data.get(..64).unwrap_or(data);
            let starts_like_code = [
                &b"const "[..],
                b"var ",
                b"let ",
                b"function",
                b"import ",
                b"export ",
                b"require(",
                b"#!/",
                b"<script",
            ]
            .iter()
            .any(|word| head.windows(word.len()).next() == Some(*word) || trimmed_starts_with(head, word));
            if starts_like_code
                || !matches!(
                    first_non_space(data),
                    None | Some(b'{' | b'[' | b'"' | b'-' | b'0'..=b'9' | b't' | b'f' | b'n')
                )
            {
                report("is named `.json` but does not hold JSON");
            }
        }
        "svg" => {
            let lower: Vec<u8> = data.iter().take(2 * 1024 * 1024).map(u8::to_ascii_lowercase).collect();
            if contains(&lower, b"<script") || contains(&lower, b"javascript:") || contains(&lower, b"onload=") {
                report("is an image with a script inside");
            }
        }
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "ico" => {
            let archive =
                data.starts_with(b"PK\x03\x04") || data.starts_with(&[0x1f, 0x8b]) || data.starts_with(b"Rar!");
            if archive {
                report("is named like an image but is an archive");
            }
        }
        _ => {}
    }
}

fn trimmed_starts_with(head: &[u8], word: &[u8]) -> bool {
    let start = head.iter().position(|byte| !byte.is_ascii_whitespace()).unwrap_or(head.len());
    head.get(start..).is_some_and(|rest| rest.starts_with(word))
}

fn packed(path: &str, name: &str, ext: &str, data: &[u8], findings: &mut Vec<Finding>) {
    if data.len() < PACKED_MIN_BYTES || LOCKFILES.contains(&name) || !PACKED_EXTENSIONS.contains(&ext) {
        return;
    }
    let longest = data.split(|byte| *byte == b'\n').map(<[u8]>::len).max().unwrap_or(0);
    let dense = entropy(data) > PACKED_ENTROPY;
    if longest > PACKED_LINE_BYTES || dense {
        findings.push(
            Finding::new(
                "file.packed",
                Class::Review,
                format!("`{path}` is {} KiB of minified or encoded text; a reviewer cannot read it", data.len() / 1024),
            )
            .at(path, None),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(path: &str, data: &[u8]) -> Vec<(String, Class)> {
        let mut findings = Vec::new();
        check(path, data, false, &mut findings);
        findings.into_iter().map(|finding| (finding.code, finding.class)).collect()
    }

    #[test]
    fn a_binary_is_found_by_its_content_whatever_its_name() {
        assert_eq!(run("data.json", b"\x7fELF\x02\x01"), [("file.binary".to_owned(), Class::Block)]);
        let mut pe = vec![0_u8; 0x80];
        pe[0] = b'M';
        pe[1] = b'Z';
        pe[0x3c] = 0x40;
        pe[0x40..0x44].copy_from_slice(b"PE\0\0");
        assert_eq!(run("notes.txt", &pe), [("file.binary".to_owned(), Class::Block)]);
        assert_eq!(run("build/addon.node", b"x"), [("file.binary".to_owned(), Class::Block)]);
        assert!(run("notes.txt", b"MZ is a text that starts with letters").is_empty());
    }

    #[test]
    fn credentials_and_repository_data_are_forbidden_outside_dependencies() {
        for path in [".env", ".env.production", "cert/server.pem", ".git/config", "id_rsa", "x/.npmrc"] {
            assert_eq!(run(path, b"x"), [("file.forbidden".to_owned(), Class::Block)], "{path}");
        }
        assert!(run(".env.example", b"X=").is_empty());
        let mut findings = Vec::new();
        check("node_modules/tls/test/key.pem", b"x", true, &mut findings);
        assert!(findings.is_empty());
    }

    #[test]
    fn a_file_that_is_not_what_its_name_says_is_review() {
        assert_eq!(
            run("config.json", b"const x = require('child_process');"),
            [("file.type_mismatch".to_owned(), Class::Review)]
        );
        assert_eq!(
            run("logo.svg", b"<svg><script>alert(1)</script></svg>"),
            [("file.type_mismatch".to_owned(), Class::Review)]
        );
        assert_eq!(run("a.png", b"PK\x03\x04rest"), [("file.type_mismatch".to_owned(), Class::Review)]);
        assert!(run("config.json", b"{\"a\": 1}").is_empty());
    }

    #[test]
    fn a_big_one_line_script_is_packed_but_a_lockfile_is_not() {
        let line = vec![b'a'; 250_000];
        assert_eq!(run("dist/bundle.js", &line), [("file.packed".to_owned(), Class::Review)]);
        let lock = [b"{\"a\":\"".as_slice(), &line, b"\"}"].concat();
        assert!(run("package-lock.json", &lock).is_empty());
        assert!(run("small.js", b"let a = 1;").is_empty());
    }
}
