//! A gateway store written by graphrt 0.6.5 opens in this build (docs/upgrading.md).
//!
//! `tests/fixtures/0.6.5/gateway.db` was written by the released 0.6.5 gateway
//! binary (`graphrt gateway --dev`): one succeeded run of `examples/hello.yaml`
//! and one run of `examples/approval.yaml` paused at its human input node.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::PathBuf;

use graphrt_core::store::{RunFilter, RunStatus, RunStore, StoreError};
use graphrt_gateway::store::{SCHEMA_VERSION, SqliteStore};
use rusqlite::Connection;

const SUCCEEDED: &str = "run-02a77ab85672e3373693998d040446ce";
const PAUSED: &str = "run-171bedccd765fd6757a79cde511d6db3";

/// A copy of the fixture in its own directory, so the test never changes the committed file.
fn fixture_copy(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-gw-upgrade-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let target = dir.join("gateway.db");
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/0.6.5/gateway.db");
    std::fs::copy(source, &target).expect("copy fixture");
    target
}

fn user_version(path: &std::path::Path) -> i64 {
    let connection = Connection::open(path).expect("open");
    connection.query_row("PRAGMA user_version", [], |row| row.get(0)).expect("user_version")
}

#[tokio::test]
async fn opens_a_store_of_0_6_5_and_stamps_its_schema_version() {
    let path = fixture_copy("open");
    assert_eq!(user_version(&path), 0, "0.6.5 did not version its schema");

    let store = SqliteStore::open(&path).expect("0.6.5 store opens");
    let page = store.list(RunFilter::default()).await.expect("list");
    let mut ids: Vec<&str> = page.runs.iter().map(|run| run.run_id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, [SUCCEEDED, PAUSED]);

    let done = store.get(SUCCEEDED).await.expect("get").expect("run kept");
    assert_eq!(done.status, RunStatus::Succeeded);
    assert_eq!(done.outputs.get("greeting").and_then(|value| value.as_str()), Some("Hello, Ada."));
    assert_eq!(store.events(SUCCEEDED, 0).await.expect("events").len(), 8);

    let paused = store.get(PAUSED).await.expect("get").expect("run kept");
    assert_eq!(paused.status, RunStatus::Paused);
    let snapshot = store.load_snapshot(PAUSED).await.expect("snapshot").expect("paused run has one");
    assert_eq!(snapshot.format, graphrt_core::snapshot::SNAPSHOT_FORMAT);
    assert_eq!(snapshot.run_id, PAUSED);
    drop(store);

    assert_eq!(user_version(&path), SCHEMA_VERSION);
    SqliteStore::open(&path).expect("opens again once stamped");
    let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
}

#[test]
fn refuses_a_store_of_a_newer_schema() {
    let path = fixture_copy("newer");
    Connection::open(&path).expect("open").pragma_update(None, "user_version", SCHEMA_VERSION + 1).expect("stamp");
    let Err(error) = SqliteStore::open(&path) else { panic!("a newer schema must be refused") };
    assert!(matches!(error, StoreError::Conflict(_)), "{error:?}");
    assert!(error.to_string().contains("upgrade graphrt"), "{error}");
    assert_eq!(user_version(&path), SCHEMA_VERSION + 1, "left as it was");
    let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
}
