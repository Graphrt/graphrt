//! A run store directory written by graphrt 0.6.5 opens in this build
//! (docs/upgrading.md): its runs are listed, and its paused run resumes.
//!
//! `tests/fixtures/0.6.5/run-store` was written by the released 0.6.5 binary,
//! `graphrt serve DIR --store run-store` with `examples/hello.yaml` and
//! `examples/approval.yaml`: one succeeded run and one paused at its human
//! input node.
#![cfg(feature = "serve")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use graphrt_cli::serve::{build_state, discover, router};
use graphrt_cli::setup::ServiceOptions;
use graphrt_cli::store::{FileStore, STORE_FORMAT};
use graphrt_core::engine::Limits;
use graphrt_core::store::RunStore;
use http_body_util::BodyExt;
use serde_json::{Value as Json, json};
use tower::ServiceExt;

const SUCCEEDED: &str = "run-18ecb193e8710ba9-1";
const PAUSED: &str = "run-18ecb197875059ee-1";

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

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-store-upgrade-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn fixture_copy(tag: &str) -> PathBuf {
    let dir = temp(tag);
    copy_dir(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/0.6.5/run-store"), &dir);
    dir
}

fn workflows(tag: &str) -> PathBuf {
    let dir = temp(&format!("{tag}-wf"));
    std::fs::create_dir_all(&dir).unwrap();
    let examples = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    for name in ["hello.yaml", "approval.yaml"] {
        std::fs::copy(examples.join(name), dir.join(name)).unwrap();
    }
    dir
}

async fn send(app: &axum::Router, request: Request<Body>) -> (StatusCode, Json) {
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let body = response.into_body().collect().await.expect("body").to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Json::Null))
}

#[tokio::test]
async fn serves_and_resumes_the_runs_of_0_6_5() {
    let dir = fixture_copy("serve");
    assert!(!dir.join("format").exists(), "0.6.5 wrote no format file");
    let store: Arc<dyn RunStore> = Arc::new(FileStore::open(&dir).expect("0.6.5 store opens"));
    assert_eq!(std::fs::read_to_string(dir.join("format")).unwrap().trim(), STORE_FORMAT.to_string());

    let wf = workflows("serve");
    let options = ServiceOptions {
        plugins: graphrt_cli::extensions::PluginOptions { no_default: true, ..Default::default() },
        ..ServiceOptions::default()
    };
    let files = discover(&wf).expect("discover");
    let state = build_state(&files, &options, Limits::default(), None).await.expect("state").with_store(store);
    let app = router(Arc::new(state), 1 << 20);

    let (status, list) = send(&app, Request::get("/v1/runs").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let mut ids: Vec<&str> =
        list["runs"].as_array().unwrap().iter().map(|run| run["run_id"].as_str().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, [SUCCEEDED, PAUSED]);

    let (status, done) = send(&app, Request::get(format!("/v1/runs/{SUCCEEDED}")).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["outputs"]["greeting"], "Hello, Ada.");

    // The snapshot stored by 0.6.5 resumes on this build (same graph fingerprint, same snapshot format).
    let resume = json!({ "inputs": { "review": { "action": "approve", "values": { "note": "ok" } } } });
    let request = Request::post(format!("/v1/runs/{PAUSED}/resume"))
        .header("content-type", "application/json")
        .body(Body::from(resume.to_string()))
        .unwrap();
    let (status, result) = send(&app, request).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["status"], "succeeded", "{result}");
    assert_eq!(result["answer"], "Approved 1200 (ok)");

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&wf);
}

#[test]
fn refuses_a_store_of_a_newer_format() {
    let dir = fixture_copy("newer");
    std::fs::write(dir.join("format"), format!("{}\n", STORE_FORMAT + 1)).unwrap();
    let error = FileStore::open(&dir).expect_err("a newer format is refused");
    assert!(error.to_string().contains("upgrade graphrt"), "{error}");
    std::fs::write(dir.join("format"), "one\n").unwrap();
    assert!(FileStore::open(&dir).is_err(), "a format that is not a number is refused");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Releases after 0.6.5 whose run store is kept as a fixture (`scripts/make-store-fixtures.sh <version>`).
/// Each fixture carries the two workflows of its runs, so the paused run resumes on the graph it paused on.
const LATER_VERSIONS: [&str; 2] = ["0.12.1", "0.18.0"];

fn later_fixture(version: &str, tag: &str) -> (PathBuf, PathBuf) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/{version}"));
    let store = temp(&format!("{version}-{tag}"));
    copy_dir(&root.join("run-store"), &store);
    let flows = temp(&format!("{version}-{tag}-wf"));
    copy_dir(&root.join("workflows"), &flows);
    (store, flows)
}

#[tokio::test]
async fn serves_and_resumes_the_runs_of_later_releases() {
    for version in LATER_VERSIONS {
        let (dir, wf) = later_fixture(version, "serve");
        let written = std::fs::read_to_string(dir.join("format")).unwrap();
        assert_eq!(written.trim(), STORE_FORMAT.to_string(), "{version} wrote the format of this build");
        let store: Arc<dyn RunStore> =
            Arc::new(FileStore::open(&dir).unwrap_or_else(|error| panic!("{version}: {error}")));

        let options = ServiceOptions {
            plugins: graphrt_cli::extensions::PluginOptions { no_default: true, ..Default::default() },
            ..ServiceOptions::default()
        };
        let files = discover(&wf).expect("discover");
        let state = build_state(&files, &options, Limits::default(), None).await.expect("state").with_store(store);
        let app = router(Arc::new(state), 1 << 20);

        let (status, list) = send(&app, Request::get("/v1/runs").body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::OK, "{version}: {list}");
        let runs = list["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 2, "{version}: {list}");
        let id_of = |status: &str| {
            runs.iter()
                .find(|run| run["status"] == status)
                .and_then(|run| run["run_id"].as_str())
                .unwrap_or_else(|| panic!("{version}: a {status} run in {list}"))
                .to_owned()
        };

        let succeeded = id_of("succeeded");
        let (status, done) =
            send(&app, Request::get(format!("/v1/runs/{succeeded}")).body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::OK, "{version}: {done}");
        assert_eq!(done["outputs"]["greeting"], "Hello, Ada.", "{version}");
        let (status, _) =
            send(&app, Request::get(format!("/v1/runs/{succeeded}/events")).body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::OK, "{version}: events of the old run are served");

        // The snapshot of the old release resumes here: same graph fingerprint, same snapshot format.
        let paused = id_of("paused");
        let resume = json!({ "inputs": { "review": { "action": "approve", "values": { "note": "ok" } } } });
        let request = Request::post(format!("/v1/runs/{paused}/resume"))
            .header("content-type", "application/json")
            .body(Body::from(resume.to_string()))
            .unwrap();
        let (status, result) = send(&app, request).await;
        assert_eq!(status, StatusCode::OK, "{version}: {result}");
        assert_eq!(result["status"], "succeeded", "{version}: {result}");
        assert_eq!(result["answer"], "Approved 1200 (ok)", "{version}");

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&wf);
    }
}

#[test]
fn refuses_a_store_of_a_newer_format_in_every_release() {
    for version in LATER_VERSIONS {
        let (dir, wf) = later_fixture(version, "newer");
        std::fs::write(dir.join("format"), format!("{}\n", STORE_FORMAT + 1)).unwrap();
        let error = FileStore::open(&dir).expect_err("a newer format is refused");
        assert!(error.to_string().contains("upgrade graphrt"), "{version}: {error}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&wf);
    }
}
