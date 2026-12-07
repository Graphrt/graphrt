//! Regression on real plugins: the plugins of Graphrt/graphrt-plugins must scan with no `block` finding under
//! the `first-party` profile (design 12.2, point 1).
//!
//! Needs a checkout, so it is ignored by default:
//!
//! ```text
//! GRAPHRT_PLUGINS_DIR=/path/to/graphrt-plugins cargo test -p graphrt-plugin-scan --features testkit \
//!     --test first_party -- --ignored
//! ```

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};

use graphrt_plugin_scan::testkit::{Content, Entry, tar_gz};
use graphrt_plugin_scan::{Class, Options, Profile, scan};

fn pack(folder: &Path, name: &str) -> Vec<u8> {
    fn collect(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().filter_map(Result::ok) {
            let path = entry.path();
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if file_name.starts_with('.') || file_name == "node_modules" {
                continue;
            }
            if path.is_dir() {
                collect(root, &path, out);
            } else if path.is_file() {
                out.push(path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut files = Vec::new();
    collect(folder, folder, &mut files);
    files.sort();
    let mut entries = vec![Entry::dir(name)];
    for relative in files {
        let data = std::fs::read(folder.join(&relative)).unwrap();
        entries.push(Entry::file(&format!("{name}/{relative}"), Content::Bytes(data)));
    }
    tar_gz(&entries)
}

#[test]
#[ignore = "needs GRAPHRT_PLUGINS_DIR, a checkout of Graphrt/graphrt-plugins"]
fn the_first_party_plugins_have_no_block_finding() {
    let dir = PathBuf::from(std::env::var("GRAPHRT_PLUGINS_DIR").expect("set GRAPHRT_PLUGINS_DIR"));
    let mut checked = 0;
    let mut blocked = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap().filter_map(Result::ok) {
        let folder = entry.path();
        if !folder.join("graphrt-plugin.json").is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let report = scan(&pack(&folder, &name), &Options { profile: Profile::FirstParty, ..Options::default() });
        checked += 1;
        for finding in report.of_class(Class::Block) {
            blocked.push(format!("{name}: {} {:?}:{:?} {}", finding.code, finding.file, finding.line, finding.message));
        }
    }
    assert!(checked >= 100, "only {checked} plugins found in {}", dir.display());
    assert!(blocked.is_empty(), "{} block findings in {checked} plugins:\n{}", blocked.len(), blocked.join("\n"));
}
