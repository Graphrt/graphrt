//! A memory store written by graphrt 0.6.5 opens in this build (docs/upgrading.md).
//!
//! `tests/fixtures/0.6.5/memory` was written by the released 0.6.5 binary:
//!
//! ```sh
//! graphrt memory --dir memory add support "The agent answers in Bahasa Indonesia"
//! graphrt memory --dir memory add support --user user-1 "Prefers short answers"
//! ```

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use graphrt_core::memory::{MemoryScope, MemoryStatus};
use graphrt_memory::{ListFilter, MemoryStore};

/// When the fixture was written: its notes expire 90 days later, so the test reads it at that time.
const WRITTEN_MS: u64 = 1_796_005_560_200;
/// The CLI names a user it is given `api/<id>`.
const USER: &str = "api/user-1";

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn fixture_copy(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-memory-upgrade-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/0.6.5/memory"), &dir);
    dir
}

fn texts(records: &[graphrt_core::memory::MemoryRecord]) -> Vec<&str> {
    records.iter().map(|record| record.text.as_str()).collect()
}

#[tokio::test]
async fn reads_the_notes_of_0_6_5() {
    let root = fixture_copy("read");
    let store = MemoryStore::open(&root).with_clock(Arc::new(|| WRITTEN_MS));

    let agent = store.list(&MemoryScope::agent(None, "support"), &ListFilter::default()).await.unwrap();
    assert_eq!(texts(&agent), ["The agent answers in Bahasa Indonesia"]);
    assert_eq!(agent[0].status, MemoryStatus::Active);

    let user = store.list(&MemoryScope::user(None, "support", USER), &ListFilter::default()).await.unwrap();
    assert_eq!(texts(&user), ["Prefers short answers"]);

    let export = store.export_user(&MemoryScope::user(None, "support", USER)).await.unwrap();
    assert!(export.to_string().contains("Prefers short answers"), "{export}");
    assert!(!store.audit(None, "support", 10).await.unwrap().is_empty(), "the 0.6.5 audit log is read");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn refuses_a_scope_file_of_a_newer_format() {
    let root = fixture_copy("newer");
    let path = root.join("_/support/agent.json");
    let text = std::fs::read_to_string(&path).unwrap().replacen("\"format\":1", "\"format\":2", 1);
    std::fs::write(&path, text).unwrap();
    let store = MemoryStore::open(&root).with_clock(Arc::new(|| WRITTEN_MS));
    let error = store.list(&MemoryScope::agent(None, "support"), &ListFilter::default()).await.unwrap_err();
    assert!(error.to_string().contains("memory format 2"), "{error}");
    let _ = std::fs::remove_dir_all(&root);
}
