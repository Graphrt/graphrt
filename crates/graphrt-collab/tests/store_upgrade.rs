//! The data directory of a collaboration server written by an older graphrt opens in this build
//! (docs/upgrading.md, docs/disk-formats.md): its accounts, workspaces and projects are there, a
//! person can join, edit the old project and read its history.
//!
//! `tests/fixtures/0.18.0/data` was written by the released 0.18.0 server
//! (`ghcr.io/graphrt/graphrt:0.18.0-collab`), see `write_the_fixture` below. Servers up to 0.18 wrote
//! no `format` file: this build writes it when it opens such a directory.

#![cfg(all(feature = "server", feature = "client"))]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use graphrt_collab::ProjectDoc;
use graphrt_collab::client::{Api, LiveEvent, LiveOptions, LiveProject, TokenSource};
use graphrt_collab::server::{CollabConfig, DATA_FORMAT, Options, Server};
use graphrt_console::Role;
use serde_json::{Value, json};

const SIGNING_KEY: &str = "0f0e0d0c0b0a09080706050403020100ffeeddccbbaa99887766554433221100";
const MERGED_PROMPT: &str = "Politely, you answer support questions in Indonesian.";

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
    let dir = std::env::temp_dir().join(format!("graphrt-collab-upgrade-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/0.18.0/data"), &dir);
    dir
}

fn config(data_dir: &Path, port: u16) -> CollabConfig {
    let yaml = format!("public_url: http://127.0.0.1:{port}\ndata_dir: {}\n", data_dir.display());
    graphrt_core::yaml::from_str(&yaml, true).unwrap()
}

fn options(data_dir: &Path, port: u16) -> Options {
    Options {
        config: config(data_dir, port),
        signing_key: Some(SIGNING_KEY.into()),
        secrets_key: None,
        client_ids: Default::default(),
        client_secrets: Default::default(),
        verifiers: None,
    }
}

async fn serve(server: &Arc<Server>, tcp: tokio::net::TcpListener) -> tokio::sync::oneshot::Sender<()> {
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let running = Arc::clone(server);
    tokio::spawn(async move {
        graphrt_collab::server::http::serve_on(running, tcp, async {
            let _ = stopped.await;
        })
        .await
        .unwrap();
    });
    stop
}

#[tokio::test]
async fn a_server_of_0_18_opens_in_this_build_and_its_project_is_there() {
    let dir = fixture_copy("open");
    assert!(!dir.join("format").exists(), "0.18 wrote no format file");
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = tcp.local_addr().unwrap().port();
    let server = Server::open(options(&dir, port)).expect("a 0.18 directory opens");
    assert_eq!(std::fs::read_to_string(dir.join("format")).unwrap().trim(), DATA_FORMAT.to_string());
    let stop = serve(&server, tcp).await;

    // Someone new is invited to the old workspace by name, and sees what was there.
    let (workspace, code) = server.bootstrap_invite("Fixture team", Role::Owner, None, 1).unwrap();
    let api = Api::new(&format!("http://127.0.0.1:{port}")).unwrap();
    let redeemed = api.redeem_invite(&code, None, Some("Citra"), "upgrade-test").await.unwrap();
    let access = redeemed.access_token.clone().unwrap();
    assert_eq!(redeemed.workspace["id"], workspace);
    assert_eq!(redeemed.workspace["name"], "Fixture team");

    let projects = api.get(&access, &format!("/v1/workspaces/{workspace}/projects")).await.unwrap();
    let listed = projects["projects"].as_array().expect("projects");
    assert_eq!(listed.len(), 1, "{projects}");
    assert_eq!(listed[0]["name"], "Support bot");
    let project = listed[0]["id"].as_str().unwrap().to_owned();

    let stored = api.get(&access, &format!("/v1/workspaces/{workspace}/projects/{project}")).await.unwrap();
    assert_eq!(stored["content"]["name"], "Support bot", "{stored}");
    assert_eq!(stored["content"]["flow"]["graph"]["nodes"][1]["prompt"], MERGED_PROMPT, "{stored}");
    assert_eq!(stored["content"]["flow"]["graph"]["nodes"][2]["id"], "notify", "{stored}");

    let versions = api.get(&access, &format!("/v1/workspaces/{workspace}/projects/{project}/versions")).await.unwrap();
    assert!(!versions["versions"].as_array().unwrap().is_empty(), "the history of the old project is read: {versions}");

    // The old project keeps working live: a client of this build edits it and the edit is stored.
    let (scoped, _) = api.scoped_token(&access, &workspace).await.unwrap();
    let token: TokenSource = Arc::new(move || {
        let scoped = scoped.clone();
        Box::pin(async move { Ok(scoped) })
    });
    let (live, mut events) = LiveProject::start(
        ProjectDoc::new(),
        LiveOptions {
            url: api.sync_url(&workspace, &project),
            token,
            renew_every: Duration::from_secs(240),
            max_backoff: Duration::from_secs(2),
        },
    );
    let synced = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.expect("events") {
                LiveEvent::Synced(content) => return content,
                other => eprintln!("[event] {other:?}"),
            }
        }
    })
    .await
    .expect("synced with the old project");
    assert_eq!(synced["flow"]["graph"]["nodes"][1]["prompt"], MERGED_PROMPT);
    let mut edited = live.json();
    edited["name"] = json!("Support bot (after the upgrade)");
    assert!(live.edit(edited.as_object().unwrap().clone()).await.unwrap());
    tokio::time::sleep(Duration::from_millis(500)).await;
    let stored = api.get(&access, &format!("/v1/workspaces/{workspace}/projects/{project}")).await.unwrap();
    assert_eq!(stored["content"]["name"], "Support bot (after the upgrade)");

    live.close();
    let _ = stop.send(());
    server.shutdown();
    drop(server);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // After this build wrote to it, a second start of the same directory still opens and reads the project.
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = tcp.local_addr().unwrap().port();
    let again = Server::open(options(&dir, port)).expect("opens again");
    let (_, code) = again.bootstrap_invite("Fixture team", Role::Viewer, None, 1).unwrap();
    let stop = serve(&again, tcp).await;
    let api = Api::new(&format!("http://127.0.0.1:{port}")).unwrap();
    let redeemed = api.redeem_invite(&code, None, Some("Dewi"), "upgrade-test").await.unwrap();
    let stored = api
        .get(redeemed.access_token.as_deref().unwrap(), &format!("/v1/workspaces/{workspace}/projects/{project}"))
        .await
        .unwrap();
    assert_eq!(stored["content"]["name"], "Support bot (after the upgrade)");
    let _ = stop.send(());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn refuses_a_data_directory_of_a_newer_format_and_leaves_it_alone() {
    let dir = fixture_copy("newer");
    let marker = dir.join("format");
    std::fs::write(&marker, format!("{}\n", DATA_FORMAT + 1)).unwrap();
    let Err(error) = Server::open(options(&dir, 8790)) else { panic!("a newer format is refused") };
    assert!(error.to_string().contains("upgrade graphrt"), "{error}");
    assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), (DATA_FORMAT + 1).to_string(), "left as it was");

    std::fs::write(&marker, "one\n").unwrap();
    let Err(error) = Server::open(options(&dir, 8790)) else { panic!("a format that is no number is refused") };
    assert!(error.to_string().contains("not a format number"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_empty_directory_gets_the_format_of_this_build() {
    let dir = std::env::temp_dir().join(format!("graphrt-collab-upgrade-new-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    Server::open(options(&dir, 8790)).expect("opens");
    assert_eq!(std::fs::read_to_string(dir.join("format")).unwrap().trim(), DATA_FORMAT.to_string());
    let _ = std::fs::remove_dir_all(&dir);
}

// --- How the fixture was written ---------------------------------------------------------------

async fn join(api: &Api, code: &str, name: &str) -> (String, Value) {
    let redeemed = api.redeem_invite(code, None, Some(name), "fixture").await.unwrap();
    (redeemed.access_token.clone().unwrap(), redeemed.workspace)
}

/// Writes the contents of `tests/fixtures/<version>/data` through a released server:
///
/// ```sh
/// docker run -d --name collab -p 127.0.0.1:18790:18790 -v "$PWD/cfg:/cfg" -v "$PWD/data:/data" \
///   ghcr.io/graphrt/graphrt:0.18.0-collab collab serve --config /cfg/collab.yaml
/// # collab.yaml: public_url http://127.0.0.1:18790, listen 0.0.0.0:18790, data_dir /data
/// GRAPHRT_COLLAB_FIXTURE_URL=http://127.0.0.1:18790 \
/// GRAPHRT_COLLAB_FIXTURE_OWNER=<code of `collab invite --workspace "Fixture team"`> \
///   cargo test -p graphrt-collab --all-features --test store_upgrade -- --ignored
/// docker stop -t 40 collab    # rooms are saved 30 seconds after the last person leaves
/// ```
///
/// Then copy `data` to `tests/fixtures/<version>/data` without `signing.key` and `append.lock`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "writes the fixture through a released server"]
async fn write_the_fixture() {
    let url = std::env::var("GRAPHRT_COLLAB_FIXTURE_URL").expect("GRAPHRT_COLLAB_FIXTURE_URL");
    let owner = std::env::var("GRAPHRT_COLLAB_FIXTURE_OWNER").expect("GRAPHRT_COLLAB_FIXTURE_OWNER");
    let api = Api::new(&url).unwrap();
    let (ana, workspace) = join(&api, &owner, "Ana").await;
    let ws = workspace["id"].as_str().unwrap().to_owned();
    let flow = json!({
        "name": "Support bot",
        "flow": {"version": "1", "graph": {
            "nodes": [
                {"id": "start", "type": "start"},
                {"id": "llm", "type": "llm", "prompt": "You answer support questions."},
                {"id": "end", "type": "end"}
            ],
            "edges": [{"source": "start", "target": "llm"}, {"source": "llm", "target": "end"}]
        }},
        "layout": {"start": {"x": 0, "y": 0}, "llm": {"x": 200, "y": 0}, "end": {"x": 400, "y": 0}}
    });
    let created = api
        .post(&ana, &format!("/v1/workspaces/{ws}/projects"), &json!({"name": "Support bot", "content": flow}))
        .await
        .unwrap();
    let project = created["id"].as_str().unwrap().to_owned();
    let invite = api
        .post(&ana, &format!("/v1/workspaces/{ws}/invites"), &json!({"role": "operator", "max_uses": 2}))
        .await
        .unwrap();
    let (budi, _) = join(&api, invite["link"].as_str().unwrap(), "Budi").await;

    let start = |access: String| {
        let api = api.clone();
        let ws = ws.clone();
        let token: TokenSource = {
            let api = api.clone();
            let ws = ws.clone();
            Arc::new(move || {
                let (api, access, ws) = (api.clone(), access.clone(), ws.clone());
                Box::pin(async move { api.scoped_token(&access, &ws).await.map(|(token, _)| token) })
            })
        };
        LiveProject::start(
            ProjectDoc::new(),
            LiveOptions {
                url: api.sync_url(&ws, &project),
                token,
                renew_every: Duration::from_secs(240),
                max_backoff: Duration::from_secs(2),
            },
        )
    };
    let (a, mut a_events) = start(ana.clone());
    let (b, mut b_events) = start(budi.clone());
    for events in [&mut a_events, &mut b_events] {
        loop {
            if matches!(events.recv().await.expect("events"), LiveEvent::Synced(v) if v["name"] == "Support bot") {
                break;
            }
        }
    }
    let mut on_a = a.json();
    on_a["flow"]["graph"]["nodes"][1]["prompt"] = json!("Politely, you answer support questions.");
    let mut on_b = b.json();
    on_b["flow"]["graph"]["nodes"][1]["prompt"] = json!("You answer support questions in Indonesian.");
    on_b["flow"]["graph"]["nodes"].as_array_mut().unwrap().insert(2, json!({"id": "notify", "type": "http"}));
    let (ra, rb) = tokio::join!(a.edit(on_a.as_object().unwrap().clone()), b.edit(on_b.as_object().unwrap().clone()));
    assert!(ra.unwrap() && rb.unwrap());
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(a.json(), b.json());
    assert_eq!(a.json()["flow"]["graph"]["nodes"][1]["prompt"], MERGED_PROMPT);
    a.save_version("Before the upgrade");
    tokio::time::sleep(Duration::from_secs(1)).await;
    a.close();
    b.close();
}
