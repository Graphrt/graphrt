//! Python plugin environments (`environment` in a process plugin manifest),
//! through the `graphrt` binary with a fake `uv` (`GRAPHRT_UV`), so nothing is
//! downloaded: the fake records its calls and creates a virtual environment
//! whose `python` is the host's `python3`.
#![cfg(all(unix, feature = "plugin-env", feature = "bundle"))]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const HASH: &str = "--hash=sha256:1e61c37477a1626458e36f7b1d82aa5c9b094fa4802892072e49de9c60c4c926";

/// Logs each call to `uv-calls.log` in its working directory (the runtime
/// directory), and fails `pip sync` without `--require-hashes` and
/// `--only-binary :all:`.
const FAKE_UV: &str = r#"#!/bin/sh
echo "$*" >> uv-calls.log
case "$1" in
  python) exit 0 ;;
  venv)
    for arg; do dir="$arg"; done
    mkdir -p "$dir/bin"
    printf '#!/bin/sh\nexec python3 "$@"\n' > "$dir/bin/python"
    chmod +x "$dir/bin/python"
    ;;
  pip)
    case "$*" in
      *--require-hashes*--only-binary\ :all:*) exit 0 ;;
      *) echo "fake uv: unsafe pip sync: $*" >&2; exit 3 ;;
    esac
    ;;
  export)
    out=""; prev=""
    for arg; do [ "$prev" = "--output-file" ] && out="$arg"; prev="$arg"; done
    printf 'six==1.16.0 \\\n    --hash=sha256:1e61c37477a1626458e36f7b1d82aa5c9b094fa4802892072e49de9c60c4c926\n' > "$out"
    ;;
  *) echo "fake uv: unexpected $*" >&2; exit 4 ;;
esac
"#;

struct Fixture {
    home: PathBuf,
    runtimes: PathBuf,
    uv: PathBuf,
    plugin: PathBuf,
}

fn has_python() -> bool {
    Command::new("python3").arg("--version").output().is_ok_and(|o| o.status.success())
}

/// A scaffolded Python plugin turned into one with an `environment`.
fn fixture(name: &str, requirements: &str) -> Fixture {
    let home = std::env::temp_dir().join(format!("graphrt-plugin-env-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let uv = home.join("fake-uv");
    std::fs::write(&uv, FAKE_UV).unwrap();
    std::fs::set_permissions(&uv, std::fs::Permissions::from_mode(0o755)).unwrap();
    let created =
        graphrt_in(&home, &home, &["plugin", "new", "greeter", "--lang", "python", "--dir", home.to_str().unwrap()]);
    assert!(created.status.success(), "{}", stderr(&created));
    let plugin = home.join("greeter");
    let manifest_path = plugin.join("graphrt-plugin.json");
    let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    manifest["command"] = "python".into();
    manifest["environment"] = serde_json::json!({ "python": "3.12.8", "lockfile": "requirements.txt" });
    std::fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    std::fs::write(plugin.join("requirements.txt"), requirements).unwrap();
    Fixture { runtimes: home.join("runtimes"), home, uv, plugin }
}

fn graphrt_in(home: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_graphrt"))
        .args(args)
        .current_dir(cwd)
        .env("HOME", home)
        .env_remove("GRAPHRT_PLUGIN_PATH")
        .env_remove("GRAPHRT_RUNTIME_OFFLINE")
        .output()
        .expect("spawn graphrt")
}

impl Fixture {
    fn graphrt(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_graphrt"))
            .args(args)
            .current_dir(&self.home)
            .env("HOME", &self.home)
            .env("GRAPHRT_RUNTIME_DIR", &self.runtimes)
            .env("GRAPHRT_UV", &self.uv)
            .env_remove("GRAPHRT_PLUGIN_PATH")
            .env_remove("GRAPHRT_RUNTIME_OFFLINE")
            .output()
            .expect("spawn graphrt")
    }

    fn run_example(&self, who: &str) -> Output {
        let workflow = self.plugin.join("example.yaml");
        let plugins = self.plugin.to_str().unwrap();
        self.graphrt(&[
            "run",
            workflow.to_str().unwrap(),
            "--plugins",
            plugins,
            "--no-default-plugins",
            "--input",
            &format!("who={who}"),
        ])
    }

    fn uv_calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.runtimes.join("uv-calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn run_prepares_the_environment_once_and_runs_the_plugin_in_it() {
    if !has_python() {
        eprintln!("skipping: python3 is required");
        return;
    }
    let fx = fixture("run", &format!("six==1.16.0 \\\n    {HASH}\n"));
    let out = fx.run_example("World");
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("Hello, World!"), "{}", stdout(&out));
    let calls = fx.uv_calls();
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert!(calls[0].starts_with("python install --no-bin 3.12.8"), "{calls:?}");
    assert!(calls[1].contains("venv") && calls[1].contains("--managed-python --python 3.12.8"), "{calls:?}");
    assert!(calls[2].contains("pip sync") && calls[2].ends_with("requirements.txt"), "{calls:?}");

    // The second run finds the environment ready and calls uv no more.
    let again = fx.run_example("again");
    assert!(again.status.success(), "{}", stderr(&again));
    assert!(stdout(&again).contains("Hello, again!"), "{}", stdout(&again));
    assert_eq!(fx.uv_calls().len(), 3, "{:?}", fx.uv_calls());

    // A changed lockfile is another environment.
    std::fs::write(fx.plugin.join("requirements.txt"), format!("six==1.17.0 {HASH}\n")).unwrap();
    let changed = fx.run_example("changed");
    assert!(changed.status.success(), "{}", stderr(&changed));
    assert_eq!(fx.uv_calls().len(), 6, "{:?}", fx.uv_calls());
    std::fs::remove_dir_all(&fx.home).unwrap();
}

#[test]
fn prepare_with_prune_keeps_the_environment_and_drops_uv_and_its_cache() {
    if !has_python() {
        eprintln!("skipping: python3 is required");
        return;
    }
    let fx = fixture("prune", &format!("six==1.16.0 {HASH}\n"));
    for leftover in ["uv/0.0.0/uv", "cache/wheels/six.whl"] {
        let path = fx.runtimes.join(leftover);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }
    let plugins = fx.plugin.to_str().unwrap();
    let out = fx.graphrt(&["plugin", "prepare", "--prune", "--plugins", plugins, "--no-default-plugins"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("greeter: python 3.12.8 ready"), "{}", stdout(&out));
    assert!(stdout(&out).contains("pruned uv and its cache"), "{}", stdout(&out));
    assert!(!fx.runtimes.join("uv").exists() && !fx.runtimes.join("cache").exists());
    // The pruned environment still runs, offline.
    let workflow = fx.plugin.join("example.yaml");
    let ran = Command::new(env!("CARGO_BIN_EXE_graphrt"))
        .args([
            "run",
            workflow.to_str().unwrap(),
            "--plugins",
            plugins,
            "--no-default-plugins",
            "--input",
            "who=Pruned",
        ])
        .env("HOME", &fx.home)
        .env("GRAPHRT_RUNTIME_DIR", &fx.runtimes)
        .env("GRAPHRT_RUNTIME_OFFLINE", "1")
        .env_remove("GRAPHRT_UV")
        .env_remove("GRAPHRT_PLUGIN_PATH")
        .output()
        .unwrap();
    assert!(ran.status.success(), "{}", stderr(&ran));
    assert!(stdout(&ran).contains("Hello, Pruned!"), "{}", stdout(&ran));
    std::fs::remove_dir_all(&fx.home).unwrap();
}

#[test]
fn a_requirement_without_a_hash_fails_the_plugin_before_anything_is_installed() {
    let fx = fixture("nohash", "six==1.16.0\n");
    let out = fx.graphrt(&["plugin", "prepare", "--plugins", fx.plugin.to_str().unwrap(), "--no-default-plugins"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("has no `--hash=sha256:...`"), "{}", stderr(&out));
    assert!(fx.uv_calls().is_empty(), "nothing is downloaded: {:?}", fx.uv_calls());
    std::fs::remove_dir_all(&fx.home).unwrap();
}

#[test]
fn listing_and_validating_never_prepare_an_environment() {
    let fx = fixture("list", &format!("six==1.16.0 {HASH}\n"));
    let plugins = fx.plugin.to_str().unwrap();
    let list = fx.graphrt(&["plugin", "list", "--plugins", plugins, "--no-default-plugins", "--json"]);
    assert!(list.status.success(), "{}", stderr(&list));
    assert!(stdout(&list).contains(r#""environment": "python 3.12.8""#), "{}", stdout(&list));
    let workflow = fx.plugin.join("example.yaml");
    let validate = fx.graphrt(&["validate", workflow.to_str().unwrap(), "--plugins", plugins, "--no-default-plugins"]);
    assert!(validate.status.success(), "{}", stderr(&validate));
    assert!(fx.uv_calls().is_empty(), "{:?}", fx.uv_calls());
    std::fs::remove_dir_all(&fx.home).unwrap();
}

#[test]
fn offline_prepare_fails_without_a_cached_environment() {
    let fx = fixture("offline", &format!("six==1.16.0 {HASH}\n"));
    let out = Command::new(env!("CARGO_BIN_EXE_graphrt"))
        .args(["plugin", "prepare", "--plugins", fx.plugin.to_str().unwrap(), "--no-default-plugins"])
        .env("HOME", &fx.home)
        .env("GRAPHRT_RUNTIME_DIR", &fx.runtimes)
        .env("GRAPHRT_UV", &fx.uv)
        .env("GRAPHRT_RUNTIME_OFFLINE", "1")
        .env_remove("GRAPHRT_PLUGIN_PATH")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("GRAPHRT_RUNTIME_OFFLINE forbids downloads"), "{}", stderr(&out));
    assert!(fx.uv_calls().is_empty(), "{:?}", fx.uv_calls());
    std::fs::remove_dir_all(&fx.home).unwrap();
}

#[test]
fn a_bundle_runs_its_python_plugin_only_with_the_flag() {
    if !has_python() {
        eprintln!("skipping: python3 is required");
        return;
    }
    let fx = fixture("bundle", &format!("six==1.16.0 {HASH}\n"));
    let plugins = fx.plugin.to_str().unwrap();
    let bundle = fx.home.join("greeter.grt");
    let workflow = fx.plugin.join("example.yaml");
    let built = fx.graphrt(&[
        "bundle",
        "build",
        workflow.to_str().unwrap(),
        "--plugin",
        plugins,
        "--no-default-plugins",
        "-o",
        bundle.to_str().unwrap(),
    ]);
    assert!(built.status.success(), "{}", stderr(&built));
    let inspect = fx.graphrt(&["bundle", "inspect", bundle.to_str().unwrap()]);
    assert!(stdout(&inspect).contains("python 3.12.8 provisioned by graphrt"), "{}", stdout(&inspect));

    let refused = fx.graphrt(&["run", bundle.to_str().unwrap(), "--no-default-plugins", "--input", "who=B"]);
    assert!(!refused.status.success());
    assert!(stderr(&refused).contains("pass --bundle-process-plugins"), "{}", stderr(&refused));
    assert!(fx.uv_calls().is_empty(), "{:?}", fx.uv_calls());

    let ran = fx.graphrt(&[
        "run",
        bundle.to_str().unwrap(),
        "--no-default-plugins",
        "--bundle-process-plugins",
        "--input",
        "who=Bundle",
    ]);
    assert!(ran.status.success(), "{}", stderr(&ran));
    assert!(stdout(&ran).contains("Hello, Bundle!"), "{}", stdout(&ran));
    std::fs::remove_dir_all(&fx.home).unwrap();
}

#[test]
fn the_project_uv_lock_and_src_above_the_plugin_are_used_in_place() {
    if !has_python() {
        eprintln!("skipping: python3 is required");
        return;
    }
    let fx = fixture("project-lock", "");
    std::fs::remove_file(fx.plugin.join("requirements.txt")).unwrap();
    // The project around the plugin: its uv.lock, pyproject.toml and a src layout package.
    std::fs::write(fx.home.join("uv.lock"), "version = 1\n").unwrap();
    std::fs::write(fx.home.join("pyproject.toml"), "[project]\nname = \"shop\"\n").unwrap();
    std::fs::create_dir_all(fx.home.join("src/shop_lib")).unwrap();
    std::fs::write(fx.home.join("src/shop_lib/__init__.py"), "GREETING = 'Hi from src'\n").unwrap();
    let manifest_path = fx.plugin.join("graphrt-plugin.json");
    let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    manifest["environment"] =
        serde_json::json!({ "python": "3.12.8", "lockfile": "../uv.lock", "python_path": ["../src"] });
    std::fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    let plugin_py = fx.plugin.join("plugin.py");
    let code = std::fs::read_to_string(&plugin_py).unwrap();
    let code = code.replacen(
        "greeting = f\"Hello, {name}!\"",
        "import shop_lib\n    greeting = f\"{shop_lib.GREETING}, {name}!\"",
        1,
    );
    std::fs::write(&plugin_py, code).unwrap();

    let out = fx.run_example("World");
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("Hi from src, World!"), "{}", stdout(&out));
    let calls = fx.uv_calls();
    let export = calls.iter().find(|c| c.starts_with("export")).expect("uv export");
    assert!(export.contains("--frozen") && export.contains(&format!("--project {}", fx.home.display())), "{export}");
    assert!(calls.iter().any(|c| c.contains("pip sync") && c.contains("--require-hashes")), "{calls:?}");
    std::fs::remove_dir_all(&fx.home).unwrap();
}
