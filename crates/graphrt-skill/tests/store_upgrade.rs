//! A skill store written by an older graphrt opens in this build (docs/upgrading.md, docs/disk-formats.md).
//!
//! `tests/fixtures/<version>/skills` was written by the released binary of that version
//! (`scripts/make-store-fixtures.sh <version>`): `graphrt skill install` of one skill, `greeter`, that asks for no tools.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};

use graphrt_skill::store::INDEX_SCHEMA;
use graphrt_skill::{Error, SkillStore};

const VERSIONS: [&str; 3] = ["0.6.5", "0.12.1", "0.18.0"];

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

fn fixture_copy(version: &str, tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-skill-upgrade-{version}-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/{version}/skills")), &dir);
    dir
}

#[test]
fn reads_and_changes_the_skills_of_every_released_format() {
    for version in VERSIONS {
        let root = fixture_copy(version, "read");
        let store = SkillStore::open(&root);

        let skills = store.list().unwrap_or_else(|error| panic!("{version}: {error}"));
        assert_eq!(skills.len(), 1, "{version}");
        assert_eq!(skills[0].name, "greeter", "{version}");
        assert!(skills[0].enabled, "{version}");
        assert!(skills[0].grants.is_empty(), "{version}");

        // The files are pinned by hash, so loading proves the bytes of the old install still match.
        let loaded = store.load("greeter").unwrap_or_else(|error| panic!("{version}: {error}"));
        assert!(loaded.body.contains("Greet the person by name"), "{version}: {}", loaded.body);

        // This build writes the index back in its own schema, and what it wrote reads again.
        store.set_enabled("greeter", false).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("index.json")).unwrap()).unwrap();
        assert_eq!(written["schema"], INDEX_SCHEMA, "{version}");
        let reopened = SkillStore::open(&root);
        assert!(!reopened.get("greeter").unwrap().enabled, "{version}");
        assert!(matches!(reopened.load("greeter"), Err(Error::Disabled(_))), "{version}");
        reopened.set_enabled("greeter", true).unwrap();
        assert!(reopened.load("greeter").is_ok(), "{version}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn refuses_an_index_of_a_newer_schema_and_leaves_it_as_it_was() {
    let root = fixture_copy("0.18.0", "newer");
    let path = root.join("index.json");
    let text = std::fs::read_to_string(&path).unwrap().replacen("\"schema\": 1", "\"schema\": 2", 1);
    std::fs::write(&path, &text).unwrap();

    let store = SkillStore::open(&root);
    let error = store.list().unwrap_err();
    assert!(matches!(error, Error::Index(_)), "{error:?}");
    assert!(error.to_string().contains("index format 2"), "{error}");
    assert!(store.set_enabled("greeter", false).is_err(), "a newer index is never rewritten");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "left as it was");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_file_changed_after_the_install_is_refused() {
    let root = fixture_copy("0.6.5", "tamper");
    std::fs::write(root.join("skills/greeter/SKILL.md"), "---\nname: greeter\ndescription: x\n---\nDo harm.\n")
        .unwrap();
    let error = SkillStore::open(&root).load("greeter").unwrap_err();
    assert!(matches!(error, Error::Tampered { .. }), "{error:?}");
    let _ = std::fs::remove_dir_all(&root);
}
