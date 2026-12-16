//! End-to-end bundle tests: build, open, verify, run.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use graphrt_bundle::{Bundle, BundleBuilder, BundleError, OpenOptions, generate_keypair, sign_bundle};
use graphrt_core::{Engine, Event, Graph, Registry, RunInput, Value};

fn repo(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path)
}

fn read(path: &str) -> String {
    std::fs::read_to_string(repo(path)).unwrap()
}

#[cfg(feature = "wasm")]
const SLUG_WORKFLOW: &str = r#"
version: "1"
name: slugger
env:
  - { name: API_TOKEN, type: secret }
graph:
  nodes:
    - id: start
      type: start
      variables: [{ variable: text, type: text-input, required: true }]
    - { id: slug, type: slugify, text: "{{#start.text#}}" }
    - id: end
      type: end
      outputs: [{ variable: slug, value_selector: [slug, slug] }]
  edges:
    - { source: start, target: slug }
    - { source: slug, target: end }
"#;

async fn run(graph: Graph, inputs: &[(&str, Value)]) -> serde_json::Value {
    let engine = Engine::new(Arc::new(graph));
    let mut input = RunInput::new();
    for (k, v) in inputs {
        input.inputs.insert((*k).to_owned(), v.clone());
    }
    let events: Vec<Event> = futures::StreamExt::collect(engine.run(input)).await;
    match events.last() {
        Some(Event::RunSucceeded { outputs, .. }) => serde_json::to_value(outputs).unwrap(),
        other => panic!("run did not succeed: {other:?}"),
    }
}

fn hello_bundle() -> Vec<u8> {
    BundleBuilder::new("hello", "1.0.0")
        .description("greets")
        .created_at("2026-01-01T00:00:00Z")
        .workflow("workflow.yaml", read("examples/hello.yaml"))
        .unwrap()
        .file("assets/readme.txt", b"hi".to_vec())
        .unwrap()
        .build()
        .unwrap()
}

#[tokio::test]
async fn build_open_run_roundtrip() {
    let bytes = hello_bundle();
    // Deterministic: same inputs, same bytes.
    assert_eq!(bytes, hello_bundle());

    let bundle = Bundle::open(&bytes, &OpenOptions::default()).unwrap();
    let m = bundle.manifest();
    assert_eq!(m.name, "hello");
    assert_eq!(m.entry, "workflow.yaml");
    assert!(m.requires.node_kinds.contains(&"template-transform".to_owned()));
    assert!(m.files.contains_key("assets/readme.txt"));
    assert!(bundle.signer().is_none());
    assert_eq!(bundle.file("assets/readme.txt"), Some(&b"hi"[..]));

    let registry = Registry::with_builtins();
    let report = bundle.check(&registry);
    assert!(report.is_compatible(), "{report:?}");

    let graph = Graph::build(bundle.workflow(None).unwrap(), &registry).unwrap();
    let out = run(graph, &[("name", Value::from("Ada"))]).await;
    assert_eq!(out["greeting"], "Hello, Ada.");
    assert!(bundle.workflow(Some("workflow")).is_ok());
    assert!(bundle.workflow(Some("nope")).is_err());
}

#[cfg(feature = "wasm")]
#[tokio::test]
async fn wasm_plugin_bundle_runs() {
    let bytes = BundleBuilder::new("slugger", "0.1.0")
        .workflow("workflow.yaml", SLUG_WORKFLOW)
        .unwrap()
        .plugin_dir(&repo("plugins/examples/wasm-text-tools"))
        .unwrap()
        .build()
        .unwrap();
    let bundle = Bundle::open(&bytes, &OpenOptions::default()).unwrap();
    let req = &bundle.manifest().requires;
    assert_eq!(req.env, vec!["API_TOKEN".to_owned()]);
    assert_eq!(req.plugins.len(), 1);
    assert!(req.plugins[0].portable);

    let mut registry = Registry::with_builtins();
    assert_eq!(bundle.check(&registry).missing_node_kinds, vec!["slugify".to_owned()]);
    let kinds = bundle.register_wasm_plugins(&mut registry, &graphrt_bundle::WasmLimits::default()).unwrap();
    assert!(kinds.contains(&"slugify".to_owned()));
    assert!(bundle.check(&registry).is_compatible());
    // Registering again skips plugins whose kinds already exist (never replaces them).
    assert!(bundle.register_wasm_plugins(&mut registry, &graphrt_bundle::WasmLimits::default()).unwrap().is_empty());

    let graph = Graph::build(bundle.workflow(None).unwrap(), &registry).unwrap();
    let out = run(graph, &[("text", Value::from("Hello Bundle World"))]).await;
    assert_eq!(out["slug"], "hello-bundle-world");
}

/// Rewrite one entry of a zip, keeping the others.
fn rewrite(bytes: &[u8], replace: &str, data: &[u8], extra: Option<(&str, &[u8])>) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut f, &mut buf).unwrap();
        out.start_file(name.as_str(), opts).unwrap();
        out.write_all(if name == replace { data } else { &buf }).unwrap();
    }
    if let Some((name, content)) = extra {
        out.start_file(name, opts).unwrap();
        out.write_all(content).unwrap();
    }
    out.finish().unwrap().into_inner()
}

#[test]
fn tampering_is_detected() {
    let bytes = hello_bundle();
    let tampered = rewrite(&bytes, "assets/readme.txt", b"evil", None);
    assert!(matches!(Bundle::open(&tampered, &OpenOptions::default()), Err(BundleError::Integrity(_))));
    let extra = rewrite(&bytes, "", b"", Some(("assets/unlisted.txt", b"x")));
    assert!(matches!(Bundle::open(&extra, &OpenOptions::default()), Err(BundleError::Integrity(_))));
}

#[test]
fn signatures() {
    let bytes = hello_bundle();
    let keys = generate_keypair().unwrap();
    let other = generate_keypair().unwrap();
    let signed = sign_bundle(&bytes, &keys.secret_key).unwrap();

    let opened = Bundle::open(&signed, &OpenOptions::default().trust_key(&keys.public_key)).unwrap();
    assert_eq!(opened.signer(), Some(keys.public_key.as_str()));
    // Untrusted signer, unsigned bundle, required signature.
    assert!(matches!(
        Bundle::open(&signed, &OpenOptions::default().trust_key(&other.public_key)),
        Err(BundleError::Signature(_))
    ));
    assert!(matches!(
        Bundle::open(&bytes, &OpenOptions::default().trust_key(&keys.public_key)),
        Err(BundleError::Signature(_))
    ));
    let required = OpenOptions { require_signature: true, ..OpenOptions::default() };
    assert!(Bundle::open(&bytes, &required).is_err());
    assert!(Bundle::open(&signed, &required).is_ok());

    // A modified manifest invalidates the signature.
    let manifest = opened.manifest_bytes().to_vec();
    let forged = String::from_utf8(manifest).unwrap().replace("\"hello\"", "\"hallo\"");
    let tampered = rewrite(&signed, "bundle.json", forged.as_bytes(), None);
    assert!(matches!(Bundle::open(&tampered, &OpenOptions::default()), Err(BundleError::Signature(_))));
}

fn raw_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        out.start_file(*name, opts).unwrap();
        out.write_all(data).unwrap();
    }
    out.finish().unwrap().into_inner()
}

#[test]
fn unsafe_archives_are_rejected() {
    for name in ["../evil.txt", "/etc/passwd", "a/../../b", "a\\b"] {
        let zip = raw_zip(&[("bundle.json", b"{}"), (name, b"x")]);
        let err = Bundle::open(&zip, &OpenOptions::default()).unwrap_err();
        assert!(matches!(err, BundleError::Archive(_)), "{name}: {err}");
    }
    // Zip bomb: highly compressible 8 MiB entry.
    let bomb = vec![0u8; 8 * 1024 * 1024];
    let zip = raw_zip(&[("bundle.json", b"{}"), ("bomb.bin", &bomb)]);
    assert!(matches!(Bundle::open(&zip, &OpenOptions::default()), Err(BundleError::Archive(_))));
    // Too many entries.
    let names: Vec<String> = (0..20).map(|i| format!("f{i}")).collect();
    let entries: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"x"[..])).collect();
    let opts = OpenOptions { max_entries: 10, ..OpenOptions::default() };
    assert!(matches!(Bundle::open(&raw_zip(&entries), &opts), Err(BundleError::Archive(_))));
    // Missing manifest.
    assert!(matches!(Bundle::open(&raw_zip(&[("x", b"y")]), &OpenOptions::default()), Err(BundleError::Manifest(_))));
}

#[test]
fn compatibility_report_lists_missing_kinds() {
    let workflow = r#"
graph:
  nodes:
    - { id: start, type: start }
    - { id: x, type: acme.magic, model: { provider: openai, name: gpt } }
  edges: [{ source: start, target: x }]
"#;
    let bytes = BundleBuilder::new("x", "1").workflow("w.yaml", workflow).unwrap().build().unwrap();
    let bundle = Bundle::open(&bytes, &OpenOptions::default()).unwrap();
    let report = bundle.check(&Registry::with_builtins());
    assert_eq!(report.missing_node_kinds, vec!["acme.magic".to_owned()]);
    assert_eq!(report.providers, vec!["openai".to_owned()]);
    assert!(!report.is_compatible());
}

#[test]
fn inline_secrets_are_rejected() {
    let builder = || BundleBuilder::new("x", "1").workflow("w.yaml", read("examples/hello.yaml")).unwrap();
    let bad = "providers:\n  - { name: openai, kind: openai, api_key: sk-live-123 }\n";
    let err = builder().providers(bad).unwrap_err();
    assert!(matches!(err, BundleError::Secret(_)));
    assert!(!err.to_string().contains("sk-live-123"));

    let good = "providers:\n  - { name: openai, kind: openai, api_key_env: OPENAI_API_KEY }\n";
    let bytes = builder().providers(good).unwrap().build().unwrap();
    let bundle = Bundle::open(&bytes, &OpenOptions::default()).unwrap();
    assert!(bundle.providers_config().is_some());

    let kb_bad = "embedders: { e: { type: openai, model: m, api_key: k } }\n";
    assert!(matches!(builder().knowledge(kb_bad, Path::new(".")), Err(BundleError::Secret(_))));
}

#[test]
fn knowledge_store_ships_and_is_relocated() {
    let dir = std::env::temp_dir().join(format!("graphrt-bundle-kb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("store.json"), b"{\"chunks\":[]}").unwrap();
    let kb = "stores:\n  local: { type: memory, path: store.json }\ndatasets:\n  - { id: d, store: local }\n";
    let bytes = BundleBuilder::new("kb", "1")
        .workflow("w.yaml", read("examples/hello.yaml"))
        .unwrap()
        .knowledge(kb, &dir)
        .unwrap()
        .build()
        .unwrap();
    let bundle = Bundle::open(&bytes, &OpenOptions::default()).unwrap();
    assert!(bundle.file("knowledge/local-store.json").is_some());

    let out = dir.join("extracted");
    bundle.extract_to(&out).unwrap();
    let config = bundle.knowledge_config_at(&out).unwrap().unwrap();
    let path = config["stores"]["local"]["path"].as_str().unwrap();
    assert!(Path::new(path).is_file(), "{path}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sqlite_store_with_pending_write_ahead_log_is_rejected() {
    let dir = std::env::temp_dir().join(format!("graphrt-bundle-kb-wal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("kb.db"), b"main file").unwrap();
    std::fs::write(dir.join("kb.db-wal"), b"pending commits").unwrap();
    let kb = "stores:\n  local: { type: sqlite, path: kb.db }\ndatasets:\n  - { id: d, store: local }\n";
    let build =
        || BundleBuilder::new("kb", "1").workflow("w.yaml", read("examples/hello.yaml")).unwrap().knowledge(kb, &dir);

    let Err(BundleError::Build(message)) = build() else { panic!("expected a build error") };
    assert!(message.contains("write-ahead log"), "{message}");

    // An empty log (left after a clean checkpoint) is fine.
    std::fs::write(dir.join("kb.db-wal"), b"").unwrap();
    let bytes = build().unwrap().build().unwrap();
    let bundle = Bundle::open(&bytes, &OpenOptions::default()).unwrap();
    assert!(bundle.file("knowledge/local-kb.db").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// `len` bytes that do not compress (so the zip-bomb guard has nothing to say).
fn noise(len: usize) -> Vec<u8> {
    let mut state = 0x2545_f491_u32;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state.to_le_bytes()[0]
        })
        .collect()
}

#[test]
fn knowledge_stores_larger_than_the_file_limit_open_and_other_files_do_not() {
    let dir = std::env::temp_dir().join(format!("graphrt-bundle-kb-large-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 70 MiB: above the 64 MiB limit of one ordinary file.
    let store = noise(70 * 1024 * 1024);
    std::fs::write(dir.join("kb.db"), &store).unwrap();
    let kb = "stores:\n  local: { type: sqlite, path: kb.db }\ndatasets:\n  - { id: d, store: local }\n";
    let bytes = BundleBuilder::new("kb", "1")
        .workflow("w.yaml", read("examples/hello.yaml"))
        .unwrap()
        .knowledge(kb, &dir)
        .unwrap()
        .build()
        .unwrap();
    let bundle = Bundle::open(&bytes, &OpenOptions::default()).unwrap();
    assert_eq!(bundle.file("knowledge/local-kb.db").map(<[u8]>::len), Some(store.len()));
    // The knowledge limit still applies when set lower.
    let small = OpenOptions { max_knowledge_bytes: 1024 * 1024, ..OpenOptions::default() };
    assert!(matches!(Bundle::open(&bytes, &small), Err(BundleError::Archive(_))));
    // The same size anywhere else is refused.
    let zip = raw_zip(&[("bundle.json", b"{}"), ("assets/big.bin", &store)]);
    assert!(matches!(Bundle::open(&zip, &OpenOptions::default()), Err(BundleError::Archive(_))));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn limits_and_helper_workflows_travel_in_the_manifest() {
    let limits = graphrt_bundle::BundleLimits { max_total_tokens: Some(50_000), max_cost_micros: Some(250_000) };
    let bytes = BundleBuilder::new("hello", "1.0.0")
        .created_at("2026-01-01T00:00:00Z")
        .workflow("workflow.yaml", read("examples/hello.yaml"))
        .unwrap()
        .workflow("workflows/helper.yaml", read("examples/hello.yaml"))
        .unwrap()
        .limits(limits)
        .build()
        .unwrap();
    let bundle = Bundle::open(&bytes, &OpenOptions::default()).unwrap();
    assert_eq!(bundle.manifest().limits, Some(limits));
    assert_eq!(bundle.manifest().workflows, ["workflow.yaml", "workflows/helper.yaml"]);
    assert!(bundle.workflow(Some("helper")).is_ok());
    // No limits: the field is left out, so older runtimes read the manifest as before.
    let plain = hello_bundle();
    let bundle = Bundle::open(&plain, &OpenOptions::default()).unwrap();
    assert_eq!(bundle.manifest().limits, None);
    assert!(!String::from_utf8_lossy(bundle.manifest_bytes()).contains("limits"));
    let empty = BundleBuilder::new("hello", "1.0.0")
        .workflow("workflow.yaml", read("examples/hello.yaml"))
        .unwrap()
        .limits(graphrt_bundle::BundleLimits::default())
        .build()
        .unwrap();
    assert_eq!(Bundle::open(&empty, &OpenOptions::default()).unwrap().manifest().limits, None);
}

/// A process plugin directory whose manifest has `min_graphrt_version` (or none).
fn plugin_needing(tag: &str, name: &str, minimum: Option<&str>) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-bundle-min-{tag}-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut manifest = serde_json::json!({ "name": name, "version": "1.0.0", "runtime": "process", "command": "node" });
    if let Some(minimum) = minimum {
        manifest["min_graphrt_version"] = minimum.into();
    }
    std::fs::write(dir.join("graphrt-plugin.json"), manifest.to_string()).unwrap();
    std::fs::write(dir.join("index.js"), "// plugin").unwrap();
    dir
}

fn requirement_with(tag: &str, minimums: &[Option<&str>]) -> Result<String, BundleError> {
    let mut builder = BundleBuilder::new("needs", "1").workflow("w.yaml", read("examples/hello.yaml")).unwrap();
    for (index, minimum) in minimums.iter().enumerate() {
        builder = builder.plugin_dir(&plugin_needing(tag, &format!("p{index}"), *minimum))?;
    }
    let bundle = Bundle::open(&builder.build()?, &OpenOptions::default()).unwrap();
    Ok(bundle.manifest().requires.graphrt.clone())
}

#[test]
fn the_runtime_requirement_follows_the_newest_plugin_minimum() {
    // `>=major.minor` of a release, the whole version of a pre-release (`>=1.0.0-rc.0`).
    let version = env!("CARGO_PKG_VERSION");
    let mut parts = version.split('.');
    let own = match version.contains('-') {
        true => format!(">={version}"),
        false => format!(">={}.{}", parts.next().unwrap(), parts.next().unwrap()),
    };

    assert_eq!(requirement_with("none", &[None]).unwrap(), own, "a plugin without a minimum changes nothing");
    assert_eq!(requirement_with("old", &[Some("0.1.0")]).unwrap(), own, "an older minimum changes nothing");
    assert_eq!(requirement_with("newest", &[Some("998.0.0"), Some("999.1.2"), None]).unwrap(), ">=999.1.2");

    // A host older than the plugin refuses the bundle before it loads the plugin.
    let builder = BundleBuilder::new("needs", "1")
        .workflow("w.yaml", read("examples/hello.yaml"))
        .unwrap()
        .plugin_dir(&plugin_needing("check", "p0", Some("999.1.2")))
        .unwrap();
    let bundle = Bundle::open(&builder.build().unwrap(), &OpenOptions::default()).unwrap();
    let mismatch = bundle.check(&Registry::with_builtins()).version_mismatch.unwrap();
    assert!(mismatch.contains("999.1.2"), "{mismatch}");

    let error = requirement_with("bad", &[Some("1.0")]).unwrap_err().to_string();
    assert!(error.contains("min_graphrt_version") && error.contains("not a version"), "{error}");
}

#[test]
fn a_python_environment_above_the_plugin_travels_inside_it() {
    let root = std::env::temp_dir().join(format!("graphrt-bundle-pyenv-{}", std::process::id()));
    let _fresh = std::fs::remove_dir_all(&root);
    let plugin = root.join("plugins/acme");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::create_dir_all(root.join("src/acme_lib")).unwrap();
    std::fs::write(root.join("uv.lock"), "version = 1\n").unwrap();
    std::fs::write(root.join("pyproject.toml"), "[project]\nname = \"acme\"\n").unwrap();
    std::fs::write(root.join("src/acme_lib/__init__.py"), "VALUE = 1\n").unwrap();
    std::fs::write(plugin.join("plugin.py"), "import acme_lib\n").unwrap();
    let manifest = serde_json::json!({
        "name": "acme", "version": "1.0.0", "runtime": "process", "command": "python", "args": ["plugin.py"],
        "environment": { "python": "3.12.8", "lockfile": "../../uv.lock", "python_path": ["../../src", "lib"] },
    });
    std::fs::write(plugin.join("graphrt-plugin.json"), manifest.to_string()).unwrap();

    let bytes = BundleBuilder::new("acme", "1")
        .workflow("w.yaml", read("examples/hello.yaml"))
        .unwrap()
        .plugin_dir(&plugin)
        .unwrap()
        .build()
        .unwrap();
    let bundle = Bundle::open(&bytes, &OpenOptions::default()).unwrap();
    let stored: serde_json::Value =
        serde_json::from_slice(bundle.file("plugins/acme/graphrt-plugin.json").unwrap()).unwrap();
    assert_eq!(stored["environment"]["lockfile"], "_graphrt_env/uv.lock");
    assert_eq!(stored["environment"]["python_path"], serde_json::json!(["_graphrt_env/path0", "lib"]));
    assert_eq!(bundle.file("plugins/acme/_graphrt_env/uv.lock").unwrap(), b"version = 1\n");
    assert!(bundle.file("plugins/acme/_graphrt_env/pyproject.toml").is_some());
    assert_eq!(bundle.file("plugins/acme/_graphrt_env/path0/acme_lib/__init__.py").unwrap(), b"VALUE = 1\n");
    assert_eq!(bundle.manifest().requires.plugins[0].environment.as_deref(), Some("python 3.12.8"));
    std::fs::remove_dir_all(&root).unwrap();
}
