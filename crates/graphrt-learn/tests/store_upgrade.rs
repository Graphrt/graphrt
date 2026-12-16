//! A lesson store written by graphrt 0.6.5 opens in this build (docs/upgrading.md).
//!
//! `tests/fixtures/0.6.5/learning` was written by the released 0.6.5 binary:
//!
//! ```sh
//! graphrt learn --dir learning add support "Quote the order number in every reply" --kind procedure
//! graphrt learn --dir learning add support --user user-1 "Address the user by first name"
//! ```

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};

use graphrt_core::learning::LessonScope;
use graphrt_learn::store::STORE_SCHEMA;
use graphrt_learn::{LessonFilter, LessonKind, LessonStatus, LessonStore, NewLesson};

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
    let dir = std::env::temp_dir().join(format!("graphrt-learn-upgrade-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/0.6.5/learning"), &dir);
    dir
}

#[test]
fn reads_and_extends_the_lessons_of_0_6_5() {
    let root = fixture_copy("read");
    let store = LessonStore::open(&root);

    let lessons = store.list("support", &LessonFilter::default()).unwrap();
    assert_eq!(lessons.len(), 2);
    assert!(lessons.iter().all(|lesson| lesson.status == LessonStatus::Approved));

    let notes = store.notes(&LessonScope { agent: "support".into(), user: Some(USER.into()) }).unwrap();
    assert!(notes.text.contains("Quote the order number in every reply"), "{}", notes.text);
    assert!(notes.text.contains("Address the user by first name"), "{}", notes.text);
    let others = store.notes(&LessonScope { agent: "support".into(), user: Some("api/user-2".into()) }).unwrap();
    assert!(!others.text.contains("first name"), "a user's lesson stays with the user: {}", others.text);
    assert_eq!(store.audit("support").unwrap().len(), 2);

    // This build writes the file back in the same schema.
    store
        .add(
            NewLesson {
                agent: "support".into(),
                user: None,
                kind: LessonKind::Fact,
                text: "The shop closes at 17:00".into(),
            },
            "owner",
        )
        .unwrap();
    let written: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("support/lessons.json")).unwrap()).unwrap();
    assert_eq!(written["schema"], STORE_SCHEMA);
    assert_eq!(LessonStore::open(&root).list("support", &LessonFilter::default()).unwrap().len(), 3);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn refuses_a_lessons_file_of_a_newer_schema() {
    let root = fixture_copy("newer");
    let path = root.join("support/lessons.json");
    let text = std::fs::read_to_string(&path).unwrap().replacen("\"schema\": 1", "\"schema\": 2", 1);
    std::fs::write(&path, text).unwrap();
    let error = LessonStore::open(&root).list("support", &LessonFilter::default()).unwrap_err();
    assert!(error.to_string().contains("format 2"), "{error}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Releases after 0.6.5 whose stores are kept as fixtures (`scripts/make-store-fixtures.sh <version>`).
const LATER_VERSIONS: [&str; 2] = ["0.12.1", "0.18.0"];

fn later_fixture_copy(version: &str, tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-learn-upgrade-{version}-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/{version}/learning")), &dir);
    dir
}

#[test]
fn reads_and_extends_the_lessons_of_later_releases() {
    for version in LATER_VERSIONS {
        let root = later_fixture_copy(version, "read");
        let store = LessonStore::open(&root);

        let lessons = store.list("support", &LessonFilter::default()).unwrap();
        assert_eq!(lessons.len(), 2, "{version}");
        assert!(lessons.iter().all(|lesson| lesson.status == LessonStatus::Approved), "{version}");
        let notes = store.notes(&LessonScope { agent: "support".into(), user: Some(USER.into()) }).unwrap();
        assert!(notes.text.contains("Quote the order number in every reply"), "{version}: {}", notes.text);
        assert!(notes.text.contains("Address the user by first name"), "{version}: {}", notes.text);
        assert_eq!(store.audit("support").unwrap().len(), 2, "{version}");

        store
            .add(
                NewLesson {
                    agent: "support".into(),
                    user: None,
                    kind: LessonKind::Fact,
                    text: "The shop closes at 17:00".into(),
                },
                "owner",
            )
            .unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("support/lessons.json")).unwrap()).unwrap();
        assert_eq!(written["schema"], STORE_SCHEMA, "{version}");
        assert_eq!(LessonStore::open(&root).list("support", &LessonFilter::default()).unwrap().len(), 3, "{version}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn refuses_a_lessons_file_of_a_newer_schema_in_every_release() {
    for version in LATER_VERSIONS {
        let root = later_fixture_copy(version, "newer");
        let path = root.join("support/lessons.json");
        let text = std::fs::read_to_string(&path).unwrap().replacen("\"schema\": 1", "\"schema\": 2", 1);
        std::fs::write(&path, &text).unwrap();
        let error = LessonStore::open(&root).list("support", &LessonFilter::default()).unwrap_err();
        assert!(error.to_string().contains("format 2"), "{version}: {error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "{version}: left as it was");
        let _ = std::fs::remove_dir_all(&root);
    }
}
