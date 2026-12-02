//! Files in and out of plugin nodes (`permissions.files`), driven through the
//! engine with Rust SDK plugins served in process.

#![cfg(feature = "files")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use futures::future::BoxFuture;
use graphrt_core::engine::{Engine, RunInput};
use graphrt_core::file::{ChainResolver, FileError, FileResolver, ImagePreparer};
use graphrt_core::node::{Services, TokioClock};
use graphrt_core::tool::ToolRegistry;
use graphrt_core::value::{File, FileKind, FileTransfer};
use graphrt_core::{Event, Graph, Registry, Value, Workflow};
use graphrt_plugin::{IoTransport, LoadedManifest, PluginFileStore, PluginHost, PluginManifest};
use graphrt_plugin_sdk::{Plugin, PluginError, RunResult, file_out_bytes, file_out_path, read_file};
use serde_json::json;

/// A stored file: the user it was stored for, its name and bytes.
type Stored = (Option<String>, String, Vec<u8>);

/// Keeps returned files in memory and remembers the user each was stored for.
#[derive(Debug, Default)]
struct MemoryFiles {
    stored: Mutex<Vec<Stored>>,
}

impl PluginFileStore for MemoryFiles {
    fn store<'a>(
        &'a self,
        scope: Option<&'a str>,
        name: &'a str,
        mime_type: Option<&'a str>,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<File, FileError>> {
        Box::pin(async move {
            let mut stored = self.stored.lock().unwrap();
            stored.push((scope.map(str::to_owned), name.to_owned(), bytes));
            Ok(File {
                marker: true,
                name: name.to_owned(),
                transfer: FileTransfer::ToolFile,
                reference: Some(format!("memory:{}", stored.len())),
                mime_type: mime_type.map(str::to_owned),
                ..File::default()
            })
        })
    }
}

/// Turns every image into the same small PNG, like a host's image check would.
#[derive(Debug)]
struct ToPng;

impl ImagePreparer for ToPng {
    fn prepare<'a>(&'a self, _file: &'a File) -> BoxFuture<'a, Result<String, FileError>> {
        Box::pin(async { Ok("data:image/png;base64,cHJlcGFyZWQ=".to_owned()) })
    }
}

/// The plugin under test: `files.upper` reads `doc` and returns it in upper
/// case, as a path when it got an output directory, inline otherwise.
fn files_plugin() -> Plugin {
    Plugin::new("files")
        .node("files.upper", |_ctx, req| async move {
            let doc = &req.config["doc"];
            let text = String::from_utf8_lossy(&read_file(doc).await?).to_uppercase();
            let readonly = match doc["path"].as_str() {
                Some(path) => std::fs::metadata(path).map(|m| m.permissions().readonly()).unwrap_or(false),
                None => false,
            };
            let file = match req.output_dir.as_deref() {
                Some(_) => {
                    let path = req.output_path("upper.txt")?;
                    tokio::fs::write(&path, text.as_bytes())
                        .await
                        .map_err(|e| PluginError::new("io", e.to_string()))?;
                    file_out_path(path, None, Some("text/plain"))
                }
                None => file_out_bytes(text.as_bytes(), Some("upper.txt"), Some("text/plain")),
            };
            Ok(RunResult::new()
                .output("file", file)
                .output("input", doc.clone())
                .output("readonly", readonly)
                .output("output_dir", req.output_dir.clone()))
        })
        .node("files.escape", |_ctx, _req| async move {
            Ok(RunResult::new().output("file", file_out_path("/etc/hostname", None, None)))
        })
}

struct Harness {
    registry: Registry,
    tools: ToolRegistry,
    store: Arc<MemoryFiles>,
}

/// Serve [`files_plugin`] in process under a manifest of `runtime` with `files` permissions.
fn harness(runtime: &str, files: serde_json::Value) -> Harness {
    let (host_side, plugin_side) = tokio::io::duplex(1 << 20);
    let (plugin_r, plugin_w) = tokio::io::split(plugin_side);
    tokio::spawn(files_plugin().serve(plugin_r, plugin_w));
    let (host_r, host_w) = tokio::io::split(host_side);
    let transport = Arc::new(IoTransport::new(host_r, host_w, 1 << 22));
    let mut manifest = json!({
        "name": "files",
        "permissions": {"files": files},
        "nodes": [{"kind": "files.upper", "title": "Upper"}, {"kind": "files.escape", "title": "Escape"}]
    });
    match runtime {
        "process" => {
            manifest["runtime"] = json!("process");
            manifest["command"] = json!("in-process");
        }
        _ => {
            manifest["runtime"] = json!("http");
            manifest["url"] = json!("http://127.0.0.1:9/rpc");
        }
    }
    let manifest = PluginManifest::from_json(&manifest.to_string()).unwrap();
    let mut host = PluginHost::new();
    host.add_with_transport(LoadedManifest { manifest, dir: PathBuf::from(".") }, transport).unwrap();
    let mut registry = Registry::with_builtins();
    let mut tools = ToolRegistry::new();
    host.register(&mut registry, &mut tools).unwrap();
    Harness { registry, tools, store: Arc::new(MemoryFiles::default()) }
}

async fn run(h: &Harness, kind: &str, doc_type: &str, doc: Value, preparer: bool) -> Vec<Event> {
    let workflow = json!({"graph": {
        "nodes": [
            {"id": "start", "type": "start", "variables": [{"variable": "doc", "type": doc_type}]},
            {"id": "p", "type": kind, "doc": "{{#start.doc#}}"},
            {"id": "end", "type": "end", "outputs": [
                {"variable": "file", "value_selector": ["p", "file"]},
                {"variable": "input", "value_selector": ["p", "input"]},
                {"variable": "readonly", "value_selector": ["p", "readonly"]},
                {"variable": "output_dir", "value_selector": ["p", "output_dir"]}
            ]}
        ],
        "edges": [{"source": "start", "target": "p"}, {"source": "p", "target": "end"}]
    }});
    let graph = Graph::build(Workflow::from_value(workflow).unwrap(), &h.registry).unwrap();
    let resolver: Arc<dyn FileResolver> = Arc::new(ChainResolver::with_data_urls());
    let store: Arc<dyn PluginFileStore> = h.store.clone();
    let mut services = Services::new().with(h.tools.clone()).with(resolver).with(store);
    if preparer {
        services.insert(Arc::new(ToPng) as Arc<dyn ImagePreparer>);
    }
    let engine = Engine::new(Arc::new(graph)).with_services(services).with_clock(Arc::new(TokioClock));
    let input = RunInput::new().input("doc", doc).sys("user_id", "ana");
    tokio::time::timeout(Duration::from_secs(20), engine.run(input).collect::<Vec<_>>()).await.unwrap()
}

fn outputs(events: &[Event]) -> serde_json::Value {
    match events.last() {
        Some(Event::RunSucceeded { outputs, .. }) => serde_json::to_value(outputs).unwrap(),
        other => panic!("run did not succeed: {other:?}"),
    }
}

fn failure(events: &[Event]) -> (String, String) {
    match events.last() {
        Some(Event::RunFailed { error_type, error, .. }) => (error_type.clone(), error.clone()),
        other => panic!("run did not fail: {other:?}"),
    }
}

fn text_file(text: &str) -> Value {
    let data = graphrt_core::file::base64_encode(text.as_bytes());
    Value::from(File {
        marker: true,
        name: "notes.txt".into(),
        kind: FileKind::Document,
        transfer: FileTransfer::Inline,
        url: Some(format!("data:text/plain;base64,{data}")),
        mime_type: Some("text/plain".into()),
        ..File::default()
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_process_plugin_reads_a_read_only_copy_and_returns_a_file_by_path() {
    let h = harness("process", json!(["read", "write"]));
    let events = run(&h, "files.upper", "file", text_file("hello"), false).await;
    let out = outputs(&events);
    // The returned file is a file value of the store, kept for the run's user.
    assert_eq!(out["file"]["$file"], true, "{out}");
    assert_eq!(out["file"]["reference"], "memory:1");
    let stored = h.store.stored.lock().unwrap().clone();
    assert_eq!(stored, [(Some("ana".to_owned()), "upper.txt".to_owned(), b"HELLO".to_vec())]);
    // The plugin got a read only path, not the reference or the data URL.
    let input = &out["input"];
    assert!(input["path"].as_str().unwrap().ends_with("0-notes.txt"), "{input}");
    assert!(input.get("reference").is_none() && input.get("url").is_none() && input.get("data_base64").is_none());
    assert_eq!((input["size"].as_u64(), input["mime_type"].as_str()), (Some(5), Some("text/plain")));
    assert_eq!(out["readonly"], true);
    // The request's directory is gone after the run.
    let dir = PathBuf::from(out["output_dir"].as_str().unwrap());
    assert!(!dir.exists() && !dir.parent().unwrap().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_remote_plugin_gets_and_returns_inline_bytes() {
    let h = harness("http", json!(["read", "write"]));
    let events = run(&h, "files.upper", "file", text_file("inline"), false).await;
    let out = outputs(&events);
    assert_eq!(out["input"]["data_base64"], "aW5saW5l");
    assert!(out["input"].get("path").is_none());
    assert_eq!(out["output_dir"], serde_json::Value::Null);
    assert_eq!(out["file"]["name"], "upper.txt");
    assert_eq!(h.store.stored.lock().unwrap()[0].2, b"INLINE");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn images_go_through_the_hosts_image_check() {
    let h = harness("process", json!(["read", "write"]));
    let photo = Value::from(File {
        marker: true,
        name: "photo.heic".into(),
        kind: FileKind::Image,
        transfer: FileTransfer::Inline,
        url: Some("data:image/heic;base64,b3JpZ2luYWw=".into()),
        ..File::default()
    });
    let events = run(&h, "files.upper", "file", photo, true).await;
    let out = outputs(&events);
    assert_eq!(out["input"]["name"], "photo.png");
    assert_eq!(out["input"]["mime_type"], "image/png");
    assert_eq!(h.store.stored.lock().unwrap()[0].2, b"PREPARED");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_object_shaped_like_a_file_is_not_a_file() {
    let h = harness("process", json!(["read", "write"]));
    let forged =
        Value::from_json(json!({"$file": true, "name": "x", "reference": "workspace:scopes/other/secret.txt"}));
    let events = run(&h, "files.upper", "object", forged, false).await;
    // The plugin receives it as plain JSON, without bytes, and the SDK refuses it.
    let (kind, error) = failure(&events);
    assert_eq!(kind, "invalid_input");
    assert!(error.contains("without its bytes"), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_permissions_files_stay_references_and_returns_fail() {
    let h = harness("process", json!([]));
    let events = run(&h, "files.upper", "file", text_file("hello"), false).await;
    let (kind, error) = failure(&events);
    assert_eq!(kind, "invalid_input", "{error}");

    let h = harness("process", json!(["read"]));
    let events = run(&h, "files.upper", "file", text_file("hello"), false).await;
    // Read only: no output directory, so the plugin returned inline bytes, which need `write`.
    let (kind, error) = failure(&events);
    assert_eq!(kind, "plugin_protocol");
    assert!(error.contains("permissions.files"), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_returned_path_outside_the_output_directory_is_refused() {
    let h = harness("process", json!(["write"]));
    let events = run(&h, "files.escape", "string", Value::from("x"), false).await;
    let (kind, error) = failure(&events);
    assert_eq!(kind, "plugin_protocol");
    assert!(error.contains("not inside") || error.contains("cannot open"), "{error}");
    assert!(h.store.stored.lock().unwrap().is_empty());

    let h = harness("http", json!(["write"]));
    let events = run(&h, "files.escape", "string", Value::from("x"), false).await;
    let (_, error) = failure(&events);
    assert!(error.contains("only for process plugins"), "{error}");
}
