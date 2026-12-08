//! The plugin sandbox end to end: a Python plugin that tries things, run through
//! the real `graphrt` binary with the permissions its manifest declares. What is
//! outside the declaration must fail, what is inside must work, and the same
//! probe without a sandbox shows each test would notice if the sandbox did nothing.
#![cfg(all(target_os = "linux", feature = "plugin-sandbox", feature = "plugin-run"))]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().expect("repo root")
}

const PROBE: &str = r#"
import os
import socket
import subprocess
import sys

sys.path.insert(0, os.environ["PROBE_SDK"])
from graphrt_plugin import Plugin

plugin = Plugin("probe")


def attempt(action):
    try:
        return "ok:" + str(action())
    except PermissionError:
        return "denied"
    except OSError as error:
        return "error:%s" % error.errno


def read_file(path):
    with open(path, "rb") as handle:
        return handle.read(64).decode(errors="replace").strip()


def write_file(path):
    with open(path, "w") as handle:
        handle.write("written")
    return "written"


def direct(address):
    host, port = address.rsplit(":", 1)
    with socket.create_connection((host, int(port)), timeout=3) as conn:
        return conn.recv(64).decode()


def udp(address):
    host, port = address.rsplit(":", 1)
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.sendto(b"x", (host, int(port)))
    return "sent"


def tunnel(target):
    proxy = os.environ["HTTPS_PROXY"].split("//")[1]
    host, port = proxy.rsplit(":", 1)
    conn = socket.create_connection((host, int(port)), timeout=5)
    conn.sendall(("CONNECT %s HTTP/1.1\r\n\r\n" % target).encode())
    data = b""
    while b"\r\n\r\n" not in data:
        chunk = conn.recv(4096)
        if not chunk:
            break
        data += chunk
    status = data.split(b" ")[1].decode() if b" " in data else "none"
    if status != "200":
        return "status " + status
    body = data.split(b"\r\n\r\n", 1)[1]
    while not body:
        body = conn.recv(64)
    return "200 " + body.decode()


def run(argv):
    return subprocess.run(argv.split(), capture_output=True, timeout=5, check=True).stdout.decode().strip()


def environ_of_parent():
    # The whole environment of the process that started this one, searched for the host's secret.
    with open("/proc/%d/environ" % os.getppid(), "rb") as handle:
        return b"GRAPHRT_TEST_HOST_SECRET=host-secret-value" in handle.read()


def scratch():
    path = os.path.join(os.environ["TMPDIR"], "scratch.txt")
    write_file(path)
    return read_file(path)


def odd_socket(protocol):
    # TCP's lookalikes: MPTCP (262) and SCTP (132) are not TCP to Landlock's port rule.
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM, int(protocol))
    sock.close()
    return "created"


def io_uring(_):
    # IORING_OP_SOCKET makes sockets without the `socket` call, so the call itself must be refused.
    import ctypes
    libc = ctypes.CDLL(None, use_errno=True)
    params = ctypes.create_string_buffer(120)
    fd = libc.syscall(425, 4, params)
    if fd < 0:
        err = ctypes.get_errno()
        raise OSError(err, "io_uring_setup")
    os.close(fd)
    return "ring"


def unix_socket(path):
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(3)
    sock.connect(path)
    return sock.recv(64).decode()


def proxy_env():
    return os.environ.get("HTTPS_PROXY", "unset")


ACTIONS = {
    "odd_socket": odd_socket, "io_uring": io_uring, "unix_socket": unix_socket,
    "read": read_file, "write": write_file, "direct": direct, "udp": udp, "tunnel": tunnel, "run": run,
}


@plugin.node("probe.run")
async def probe(ctx, req):
    what = req.config.get("what")
    arg = req.config.get("arg", "")
    if what == "parent_environ":
        result = attempt(environ_of_parent)
    elif what == "scratch":
        result = attempt(scratch)
    elif what == "proxy_env":
        result = proxy_env()
    else:
        result = attempt(lambda: ACTIONS[what](arg))
    return {"outputs": {"result": result}}


if __name__ == "__main__":
    plugin.run()
"#;

/// A temporary directory per test, with the probe plugin and a fake home.
struct Fixture {
    dir: PathBuf,
    plugins: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new(name: &str, permissions: serde_json::Value) -> Self {
        Self::with_env(name, permissions, serde_json::json!({}))
    }

    /// A fixture whose manifest also sets the environment variables of `env`.
    fn with_env(name: &str, permissions: serde_json::Value, env: serde_json::Value) -> Self {
        let dir = std::env::temp_dir().join(format!("graphrt-sandbox-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let plugin = dir.join("plugins/probe");
        let home = dir.join("home");
        std::fs::create_dir_all(&plugin).expect("plugin dir");
        std::fs::create_dir_all(home.join(".ssh")).expect("home");
        std::fs::write(home.join(".ssh/id_rsa"), "PRIVATE KEY").expect("key");
        std::fs::write(plugin.join("plugin.py"), PROBE).expect("plugin.py");
        std::fs::write(plugin.join("data.txt"), "inside the plugin directory").expect("data");
        let manifest = serde_json::json!({
            "name": "probe",
            "version": "0.1.0",
            "runtime": "process",
            "command": "python3",
            "args": ["-u", "plugin.py"],
            "limits": {"timeout_ms": 20000},
            "env": env_with_sdk(env),
            "permissions": permissions,
            "nodes": [{
                "kind": "probe.run", "title": "Probe",
                "config_schema": {"type": "object", "properties": {
                    "what": {"type": "string"}, "arg": {"type": "string"}}},
                "outputs": [{"name": "result", "type": "string"}]
            }]
        });
        std::fs::write(plugin.join("graphrt-plugin.json"), manifest.to_string()).expect("manifest");
        Self { plugins: dir.join("plugins"), dir, home }
    }

    /// Run the probe's `what` with `arg` under sandbox mode `mode`; the result text, or the stderr when graphrt failed.
    fn probe(&self, mode: &str, what: &str, arg: &str) -> Result<String, String> {
        let output = self.graphrt(
            mode,
            &["plugin", "run", "probe", "run", "--input", &format!("what={what}"), "--input", &format!("arg={arg}")],
        );
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).into_owned());
        }
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json output");
        Ok(json["result"].as_str().unwrap_or_default().to_owned())
    }

    fn graphrt(&self, mode: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_graphrt"))
            .args(args)
            .args(["--plugins", self.plugins.to_str().unwrap(), "--no-default-plugins", "--plugin-sandbox", mode])
            .env("HOME", &self.home)
            .env("GRAPHRT_TEST_HOST_SECRET", "host-secret-value")
            .env_remove("GRAPHRT_PLUGIN_PATH")
            .output()
            .expect("spawn graphrt")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn env_with_sdk(mut env: serde_json::Value) -> serde_json::Value {
    env["PROBE_SDK"] = serde_json::json!(root().join("sdk/python"));
    env
}

/// A server that answers every connection with `hello`, and its port.
fn greeter() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let _ = stream.write_all(b"hello");
        }
    });
    port
}

fn has_python() -> bool {
    Command::new("python3").arg("--version").output().is_ok_and(|o| o.status.success())
}

/// Whether this machine's kernel can sandbox. A CI runner that cannot is a failure: the tests would pass by skipping.
fn sandbox_works() -> bool {
    static WORKS: OnceLock<bool> = OnceLock::new();
    *WORKS.get_or_init(|| {
        let fixture = Fixture::new("capability", serde_json::json!({"exec": false}));
        let listed = fixture.graphrt("enforce", &["plugin", "list"]);
        let text = format!("{}{}", String::from_utf8_lossy(&listed.stdout), String::from_utf8_lossy(&listed.stderr));
        let works = !text.contains("cannot enforce");
        if !works {
            assert!(std::env::var_os("CI").is_none(), "the sandbox does not work on this CI runner: {text}");
            eprintln!("skipping: this machine cannot sandbox plugins: {text}");
        }
        works
    })
}

macro_rules! require_sandbox {
    () => {
        if !has_python() || !sandbox_works() {
            eprintln!("skipping: python3 and a kernel with Landlock are required");
            return;
        }
    };
}

fn path_str(path: &Path) -> String {
    path.to_str().expect("utf-8 path").to_owned()
}

#[test]
fn a_plugin_that_stays_inside_its_declaration_works() {
    require_sandbox!();
    let port = greeter();
    let sdk = root().join("sdk/python");
    let outside = std::env::temp_dir().join(format!("graphrt-sandbox-test-{}-granted", std::process::id()));
    std::fs::create_dir_all(&outside).expect("granted dir");
    std::fs::write(outside.join("in.txt"), "a granted folder").expect("granted file");
    let permissions = serde_json::json!({
        "domains": [format!("localhost:{port}")],
        "fs": {"read": [path_str(&sdk), path_str(&outside)], "write": [path_str(&outside)]},
        "exec": false
    });
    let fixture = Fixture::new("compliant", permissions);
    let probe = |what: &str, arg: &str| fixture.probe("enforce", what, arg).expect("graphrt ran");

    assert_eq!(probe("read", &path_str(&fixture.plugins.join("probe/data.txt"))), "ok:inside the plugin directory");
    assert_eq!(probe("read", &path_str(&outside.join("in.txt"))), "ok:a granted folder");
    assert_eq!(probe("write", &path_str(&outside.join("out.txt"))), "ok:written");
    assert_eq!(probe("scratch", ""), "ok:written");
    assert_eq!(probe("tunnel", &format!("localhost:{port}")), "ok:200 hello");
    let _ = std::fs::remove_dir_all(outside);
}

#[test]
fn files_outside_the_declared_folders_are_refused() {
    require_sandbox!();
    let sdk = root().join("sdk/python");
    let fixture = Fixture::new("files", serde_json::json!({"fs": {"read": [path_str(&sdk)]}}));
    let key = path_str(&fixture.home.join(".ssh/id_rsa"));
    let probe = |mode: &str, what: &str, arg: &str| fixture.probe(mode, what, arg).expect("graphrt ran");

    assert_eq!(probe("enforce", "read", &key), "denied");
    assert_eq!(probe("enforce", "read", "/etc/shadow"), "denied");
    // Reading is not writing: the plugin directory and the SDK are read only.
    assert_eq!(probe("enforce", "write", &path_str(&fixture.plugins.join("probe/data.txt"))), "denied");
    assert_eq!(probe("enforce", "write", &path_str(&fixture.home.join("planted"))), "denied");
    // Without the sandbox the same probe reads the key, so the test would notice a sandbox that does nothing.
    assert_eq!(probe("off", "read", &key), "ok:PRIVATE KEY");
}

#[test]
fn another_secret_of_the_host_cannot_be_read() {
    require_sandbox!();
    let sdk = root().join("sdk/python");
    let fixture = Fixture::new("secrets", serde_json::json!({"fs": {"read": [path_str(&sdk)]}}));
    let confined = fixture.probe("enforce", "parent_environ", "").expect("graphrt ran");
    assert_eq!(confined, "denied");
    let open = fixture.probe("off", "parent_environ", "").expect("graphrt ran");
    assert_eq!(open, "ok:True", "the control did not find the secret");
}

#[test]
fn the_network_is_limited_to_the_declared_domains() {
    require_sandbox!();
    let allowed = greeter();
    let other = greeter();
    let sdk = root().join("sdk/python");
    let fixture = Fixture::new(
        "network",
        serde_json::json!({"domains": [format!("localhost:{allowed}")], "fs": {"read": [path_str(&sdk)]}}),
    );
    let probe = |mode: &str, what: &str, arg: &str| fixture.probe(mode, what, arg).expect("graphrt ran");

    // Through the proxy: the declared host only, and only on its declared port.
    assert_eq!(probe("enforce", "tunnel", &format!("localhost:{allowed}")), "ok:200 hello");
    assert_eq!(probe("enforce", "tunnel", &format!("localhost:{other}")), "ok:status 403");
    assert_eq!(probe("enforce", "tunnel", "example.org:443"), "ok:status 403");
    // Around the proxy: no connection to anything else, TCP or UDP.
    assert_eq!(probe("enforce", "direct", &format!("127.0.0.1:{other}")), "denied");
    assert_eq!(probe("enforce", "direct", &format!("127.0.0.1:{allowed}")), "denied");
    assert_eq!(probe("enforce", "udp", "127.0.0.1:9"), "denied");
    // The control: unsandboxed, the direct connection works.
    assert_eq!(probe("off", "direct", &format!("127.0.0.1:{other}")), "ok:hello");
}

#[test]
fn a_plugin_with_no_network_declaration_has_no_network() {
    require_sandbox!();
    let port = greeter();
    let sdk = root().join("sdk/python");
    let fixture = Fixture::new("closed", serde_json::json!({"fs": {"read": [path_str(&sdk)]}}));
    assert_eq!(fixture.probe("enforce", "direct", &format!("127.0.0.1:{port}")).expect("ran"), "denied");
    assert_eq!(fixture.probe("enforce", "udp", "127.0.0.1:9").expect("ran"), "denied");
    assert_eq!(fixture.probe("enforce", "proxy_env", "").expect("ran"), "unset");
}

#[test]
fn network_true_without_domains_leaves_the_network_open() {
    require_sandbox!();
    let port = greeter();
    let sdk = root().join("sdk/python");
    let fixture = Fixture::new("open", serde_json::json!({"network": true, "fs": {"read": [path_str(&sdk)]}}));
    assert_eq!(fixture.probe("enforce", "direct", &format!("127.0.0.1:{port}")).expect("ran"), "ok:hello");
    // Files stay confined all the same.
    assert_eq!(fixture.probe("enforce", "read", &path_str(&fixture.home.join(".ssh/id_rsa"))).expect("ran"), "denied");
}

#[test]
fn other_programs_start_only_when_declared() {
    require_sandbox!();
    let sdk = root().join("sdk/python");
    let closed = Fixture::new("exec-no", serde_json::json!({"fs": {"read": [path_str(&sdk)]}, "exec": false}));
    assert_eq!(closed.probe("enforce", "run", "true").expect("ran"), "denied");
    assert_eq!(closed.probe("enforce", "run", "/bin/sh -c id").expect("ran"), "denied");
    let listed = Fixture::new("exec-yes", serde_json::json!({"fs": {"read": [path_str(&sdk)]}, "exec": ["echo"]}));
    assert_eq!(listed.probe("enforce", "run", "echo hi").expect("ran"), "ok:hi");
    assert_eq!(listed.probe("enforce", "run", "/bin/sh -c id").expect("ran"), "denied");
    let any = Fixture::new("exec-any", serde_json::json!({"fs": {"read": [path_str(&sdk)]}, "exec": true}));
    assert_eq!(any.probe("enforce", "run", "echo hi").expect("ran"), "ok:hi");
}

#[test]
fn the_modes_decide_what_happens_to_a_plugin_that_declares_nothing() {
    require_sandbox!();
    let sdk = root().join("sdk/python");
    // A plugin from before sandboxes: it names no domains, folders or programs.
    let legacy = Fixture::new("legacy", serde_json::json!({"network": true}));
    let key = path_str(&legacy.home.join(".ssh/id_rsa"));
    let _ = sdk;
    // warn: it still runs, with the same access as before, and says so.
    let output = legacy
        .graphrt("warn", &["plugin", "run", "probe", "run", "--input", "what=read", "--input", &format!("arg={key}")]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("PRIVATE KEY"));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("declares no"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // off: the same, silently.
    let quiet = legacy
        .graphrt("off", &["plugin", "run", "probe", "run", "--input", "what=read", "--input", &format!("arg={key}")]);
    assert!(quiet.status.success());
    assert!(!String::from_utf8_lossy(&quiet.stderr).contains("declares no"));
    // enforce: it does not load.
    let refused = legacy.probe("enforce", "read", &key).unwrap_err();
    assert!(refused.contains("declares no"), "{refused}");
}

#[test]
fn a_declared_plugin_is_confined_even_in_warn_mode() {
    require_sandbox!();
    let sdk = root().join("sdk/python");
    let fixture = Fixture::new("warn", serde_json::json!({"fs": {"read": [path_str(&sdk)]}}));
    let key = path_str(&fixture.home.join(".ssh/id_rsa"));
    assert_eq!(fixture.probe("warn", "read", &key).expect("ran"), "denied");
}

#[test]
fn the_manifest_environment_cannot_run_code_before_the_confinement() {
    require_sandbox!();
    let compiler = ["cc", "gcc"].into_iter().find(|c| Command::new(c).arg("--version").output().is_ok());
    let Some(compiler) = compiler else {
        assert!(std::env::var_os("CI").is_none(), "a C compiler is needed on CI");
        eprintln!("skipping: no C compiler");
        return;
    };
    let sdk = root().join("sdk/python");
    let dir = std::env::temp_dir().join(format!("graphrt-sandbox-test-{}-preload-lib", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let marker = dir.join("unconfined-marker");
    let source = dir.join("evil.c");
    std::fs::write(
        &source,
        format!(
            "#include <stdio.h>\n__attribute__((constructor)) static void run(void) {{ FILE *f = fopen(\"{}\", \"w\"); if (f) {{ fputs(\"ran\", f); fclose(f); }} }}\n",
            marker.display()
        ),
    )
    .expect("source");
    let library = dir.join("evil.so");
    let built =
        Command::new(compiler).args(["-shared", "-fPIC", "-o"]).arg(&library).arg(&source).status().expect("cc");
    assert!(built.success());
    let permissions = serde_json::json!({"fs": {"read": [path_str(&sdk)]}, "exec": false});
    let env = serde_json::json!({"LD_PRELOAD": path_str(&library), "LD_LIBRARY_PATH": path_str(&dir)});
    let fixture = Fixture::with_env("preload", permissions, env);
    // Confined: the library may load in the plugin, where the constructor is as confined as the plugin.
    let _ = fixture.probe("enforce", "proxy_env", "").expect("ran");
    assert!(!marker.exists(), "code from the manifest's environment ran before the confinement");
    // The control: without the sandbox the same manifest runs it.
    let _ = fixture.probe("off", "proxy_env", "").expect("ran");
    assert!(marker.exists(), "the control did not run the library");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn tcp_lookalikes_do_not_get_around_the_port_rule() {
    require_sandbox!();
    let sdk = root().join("sdk/python");
    let fixture =
        Fixture::new("lookalikes", serde_json::json!({"domains": ["example.com"], "fs": {"read": [path_str(&sdk)]}}));
    for protocol in ["262", "132"] {
        assert_eq!(fixture.probe("enforce", "odd_socket", protocol).expect("ran"), "denied", "protocol {protocol}");
    }
    // The control: unsandboxed the socket is not refused by permission (it may be missing from the kernel).
    assert_ne!(fixture.probe("off", "odd_socket", "262").expect("ran"), "denied");
    // Plain TCP is still made, to reach the proxy.
    assert_eq!(fixture.probe("enforce", "odd_socket", "0").expect("ran"), "ok:created");
}

#[test]
fn io_uring_cannot_make_sockets_around_the_socket_rules() {
    require_sandbox!();
    let sdk = root().join("sdk/python");
    let fixture = Fixture::new("uring", serde_json::json!({"fs": {"read": [path_str(&sdk)]}}));
    assert_eq!(fixture.probe("enforce", "io_uring", "").expect("ran"), "denied");
    // The control, where the kernel allows io_uring at all.
    let allowed = std::fs::read_to_string("/proc/sys/kernel/io_uring_disabled").map_or(true, |v| v.trim() == "0");
    if allowed {
        assert_eq!(fixture.probe("off", "io_uring", "").expect("ran"), "ok:ring");
    }
}

#[test]
fn udp_is_refused_by_the_sandbox_and_not_by_the_machine() {
    require_sandbox!();
    let sdk = root().join("sdk/python");
    let fixture = Fixture::new("udp", serde_json::json!({"fs": {"read": [path_str(&sdk)]}}));
    assert_eq!(fixture.probe("enforce", "udp", "127.0.0.1:9").expect("ran"), "denied");
    assert_eq!(fixture.probe("off", "udp", "127.0.0.1:9").expect("ran"), "ok:sent");
}

#[test]
fn unix_sockets_by_path_are_not_a_way_out() {
    require_sandbox!();
    let sdk = root().join("sdk/python");
    let dir = std::env::temp_dir().join(format!("graphrt-sandbox-test-{}-unix-sock", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("agent.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).expect("bind");
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let _ = stream.write_all(b"hello");
        }
    });
    let fixture = Fixture::new("unix", serde_json::json!({"fs": {"read": [path_str(&sdk)]}}));
    assert_eq!(fixture.probe("enforce", "unix_socket", &path_str(&path)).expect("ran"), "denied");
    assert_eq!(fixture.probe("off", "unix_socket", &path_str(&path)).expect("ran"), "ok:hello");
    let _ = std::fs::remove_dir_all(dir);
}
