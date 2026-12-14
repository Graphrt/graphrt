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
import time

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


def nap(seconds):
    time.sleep(float(seconds))
    return "slept"


def lock_attack(_):
    # What a plugin could do to the mark that tells graphrt a scratch directory is still in use: put a FIFO where the
    # lock is, in its own scratch directory and next to it. Opening a FIFO waits for a writer, forever.
    tmp = os.environ["TMPDIR"]
    tried = []
    for path in [tmp + "/.graphrt-lock", tmp + ".lock", os.path.join(os.path.dirname(tmp), "graphrt-sandbox-x.lock")]:
        try:
            if os.path.exists(path):
                os.unlink(path)
            os.mkfifo(path)
            tried.append("made")
        except OSError as error:
            tried.append("no:%s" % error.errno)
    time.sleep(6)
    return ",".join(tried)


def interfaces(_):
    # The network interfaces this process sees: a network namespace of its own has `lo` only.
    with open("/proc/self/net/dev") as handle:
        names = [line.split(":")[0].strip() for line in handle.read().splitlines()[2:]]
    return ",".join(sorted(names))


def x11(display):
    # The setup handshake of the X11 protocol, by hand: connect to the server's Unix socket and ask to be let in.
    number = display.split(":")[1].split(".")[0]
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(5)
    sock.connect("/tmp/.X11-unix/X" + number)
    sock.sendall(b"l\x00\x0b\x00\x00\x00\x00\x00\x00\x00\x00\x00")
    reply = sock.recv(8)
    return {1: "accepted", 0: "refused", 2: "authenticate"}.get(reply[0], "unknown") if reply else "closed"


def display_env(_):
    names = ["DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY", "XDG_RUNTIME_DIR"]
    return ",".join("%s=%s" % (name, os.environ[name]) for name in names if name in os.environ) or "none"


def chrome(spec):
    # A headed browser, as a browser plugin starts it: a window must open on the display. The plugin looks for it
    # the way a person would, in the list of the server's windows.
    binary, _, extra = spec.partition("|")
    profile = os.path.join(os.environ["TMPDIR"], "profile")
    try:
        process = subprocess.Popen(
            [binary, "--no-first-run", "--no-sandbox", "--disable-gpu", "--disable-breakpad",
             "--user-data-dir=" + profile] + extra.split() + ["about:blank"],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
            env=dict(os.environ, HOME=os.environ["TMPDIR"], CHROME_HEADLESS="1"))
    except OSError as error:
        return "no start: %s" % error
    try:
        for _ in range(60):
            if process.poll() is not None:
                return "exited:" + process.stderr.read().decode(errors="replace")[:1500].replace("\n", " | ")
            listing = subprocess.run(["xwininfo", "-root", "-tree"], capture_output=True, timeout=5)
            if b"about:blank" in listing.stdout:
                return "window"
            time.sleep(0.25)
        return "no window"
    finally:
        process.kill()
        process.wait()


ACTIONS = {
    "x11": x11, "display_env": display_env, "chrome": chrome,
    "odd_socket": odd_socket, "io_uring": io_uring, "unix_socket": unix_socket,
    "interfaces": interfaces, "lock_attack": lock_attack, "nap": nap,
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
    /// `--plugin-sandbox-level`, when the test sets one.
    level: Option<&'static str>,
    /// `$GRAPHRT_BWRAP`, when the test points graphrt at another bubblewrap (or at none).
    bwrap: Option<String>,
    /// Variables of the host that graphrt runs with.
    host_env: Vec<(String, String)>,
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
        Self { plugins: dir.join("plugins"), dir, home, level: None, bwrap: None, host_env: Vec::new() }
    }

    /// The same fixture run at the guard level: the kernel's rules, no network namespace.
    fn guard(mut self) -> Self {
        self.level = Some("guard");
        self
    }

    /// The same fixture run by a host that has `name` set to `value`.
    fn host_var(mut self, name: &str, value: String) -> Self {
        self.host_env.push((name.to_owned(), value));
        self
    }

    /// The same fixture on a machine where bubblewrap is at `path`.
    fn bwrap_at(mut self, path: impl Into<String>) -> Self {
        self.bwrap = Some(path.into());
        self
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
        let mut command = Command::new(env!("CARGO_BIN_EXE_graphrt"));
        command
            .args(args)
            .args(["--plugins", self.plugins.to_str().unwrap(), "--no-default-plugins", "--plugin-sandbox", mode])
            .env("HOME", &self.home)
            .env("GRAPHRT_TEST_HOST_SECRET", "host-secret-value")
            .env_remove("GRAPHRT_PLUGIN_PATH")
            .env_remove("GRAPHRT_PLUGIN_SANDBOX_LEVEL")
            .env_remove("GRAPHRT_BWRAP")
            .env_remove("DISPLAY")
            .env_remove("XAUTHORITY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("XDG_RUNTIME_DIR");
        if let Some(level) = self.level {
            command.args(["--plugin-sandbox-level", level]);
        }
        if let Some(bwrap) = &self.bwrap {
            command.env("GRAPHRT_BWRAP", bwrap);
        }
        command.envs(self.host_env.iter().map(|(name, value)| (name, value)));
        command.output().expect("spawn graphrt")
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

/// Whether this machine can run a plugin in a network namespace (bubblewrap works). A CI runner that cannot is a
/// failure: the tests of the isolated tier would pass by skipping.
fn isolation_works() -> bool {
    static WORKS: OnceLock<bool> = OnceLock::new();
    *WORKS.get_or_init(|| {
        let fixture = Fixture::new("isolation-capability", serde_json::json!({"domains": ["example.com"]}));
        let listed = fixture.graphrt("enforce", &["plugin", "list"]);
        let text = format!("{}{}", String::from_utf8_lossy(&listed.stdout), String::from_utf8_lossy(&listed.stderr));
        let works = listed.status.success() && !text.contains("cannot enforce") && !text.contains("bubblewrap");
        if !works {
            assert!(std::env::var_os("CI").is_none(), "bubblewrap does not work on this CI runner: {text}");
            eprintln!("skipping: this machine cannot isolate plugins (bubblewrap): {text}");
        }
        works
    })
}

macro_rules! require_isolation {
    () => {
        if !has_python() || !sandbox_works() || !isolation_works() {
            eprintln!("skipping: python3, Landlock and a working bubblewrap are required");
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

// The isolated tier: a network namespace of its own, so the proxy is the only way out.

#[test]
fn an_isolated_plugin_sees_no_network_interface_of_the_host() {
    require_isolation!();
    let sdk = root().join("sdk/python");
    let permissions = serde_json::json!({"domains": ["example.com"], "fs": {"read": [path_str(&sdk)]}});
    let isolated = Fixture::new("netns", permissions.clone());
    assert_eq!(isolated.probe("enforce", "interfaces", "").expect("ran"), "ok:lo");
    // The control: at the guard level the plugin sees the host's interfaces. A host with `lo` only has no
    // difference to show, and then the control says so instead of passing.
    let host: Vec<String> = std::fs::read_to_string("/proc/net/dev")
        .expect("host interfaces")
        .lines()
        .skip(2)
        .filter_map(|line| line.split(':').next().map(|n| n.trim().to_owned()))
        .collect();
    let guard = Fixture::new("netns-guard", permissions).guard();
    let seen = guard.probe("enforce", "interfaces", "").expect("ran");
    let seen = seen.strip_prefix("ok:").expect("the probe read the interfaces");
    assert_eq!(
        seen.split(',').map(str::to_owned).collect::<std::collections::BTreeSet<_>>(),
        host.into_iter().collect()
    );
}

#[test]
fn an_isolated_plugin_reaches_declared_hosts_through_the_forwarder_and_nothing_else() {
    require_isolation!();
    let allowed = greeter();
    let other = greeter();
    let sdk = root().join("sdk/python");
    let fixture = Fixture::new(
        "isolated-network",
        serde_json::json!({"domains": [format!("localhost:{allowed}")], "fs": {"read": [path_str(&sdk)]}}),
    );
    let probe = |what: &str, arg: &str| fixture.probe("enforce", what, arg).expect("graphrt ran");
    // The proxy is the forwarder inside the namespace, and says so in its variables.
    assert_eq!(probe("proxy_env", ""), "http://127.0.0.1:3128");
    assert_eq!(probe("tunnel", &format!("localhost:{allowed}")), "ok:200 hello");
    assert_eq!(probe("tunnel", &format!("localhost:{other}")), "ok:status 403");
    assert_eq!(probe("tunnel", "example.org:443"), "ok:status 403");
    assert_eq!(probe("direct", &format!("127.0.0.1:{other}")), "denied");
    assert_eq!(probe("udp", "127.0.0.1:9"), "denied");
}

#[test]
fn enforce_without_bubblewrap_refuses_a_plugin_with_domains_and_says_how_to_install_it() {
    if !has_python() || !sandbox_works() {
        return;
    }
    let sdk = root().join("sdk/python");
    let permissions = serde_json::json!({"domains": ["example.com"], "fs": {"read": [path_str(&sdk)]}});
    let missing = Fixture::new("no-bwrap", permissions.clone()).bwrap_at("/nonexistent/bwrap");
    let refused = missing.probe("enforce", "proxy_env", "").unwrap_err();
    assert!(refused.contains("apt install bubblewrap"), "{refused}");
    assert!(refused.contains("--plugin-sandbox-level guard"), "{refused}");
    // The explicit way out: accept the guard level.
    let accepted = Fixture::new("no-bwrap-guard", permissions.clone()).bwrap_at("/nonexistent/bwrap").guard();
    assert!(accepted.probe("enforce", "proxy_env", "").expect("ran").starts_with("http://127.0.0.1:"));
    // warn keeps running it with the guard and says what is missing.
    let warned = Fixture::new("no-bwrap-warn", permissions).bwrap_at("/nonexistent/bwrap");
    let output = warned.graphrt("warn", &["plugin", "list"]);
    let text = String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("apt install bubblewrap"), "{text}");
}

#[test]
fn a_plugin_without_domains_does_not_need_bubblewrap_in_enforce() {
    if !has_python() || !sandbox_works() {
        return;
    }
    let sdk = root().join("sdk/python");
    let fixture = Fixture::new("no-bwrap-files", serde_json::json!({"fs": {"read": [path_str(&sdk)]}}))
        .bwrap_at("/nonexistent/bwrap");
    assert_eq!(fixture.probe("enforce", "proxy_env", "").expect("ran"), "unset");
}

// The guard tier stays what it was, and keeps its tests: `--plugin-sandbox-level guard`.

#[test]
fn the_guard_level_limits_the_network_to_the_declared_domains() {
    require_sandbox!();
    let allowed = greeter();
    let other = greeter();
    let sdk = root().join("sdk/python");
    let fixture = Fixture::new(
        "guard-network",
        serde_json::json!({"domains": [format!("localhost:{allowed}")], "fs": {"read": [path_str(&sdk)]}}),
    )
    .guard();
    let probe = |mode: &str, what: &str, arg: &str| fixture.probe(mode, what, arg).expect("graphrt ran");
    assert!(probe("enforce", "proxy_env", "").starts_with("http://127.0.0.1:"));
    assert_ne!(probe("enforce", "proxy_env", ""), "http://127.0.0.1:3128");
    assert_eq!(probe("enforce", "tunnel", &format!("localhost:{allowed}")), "ok:200 hello");
    assert_eq!(probe("enforce", "tunnel", &format!("localhost:{other}")), "ok:status 403");
    assert_eq!(probe("enforce", "direct", &format!("127.0.0.1:{other}")), "denied");
    assert_eq!(probe("off", "direct", &format!("127.0.0.1:{other}")), "ok:hello");
}

#[test]
fn a_folder_named_by_a_variable_is_the_one_the_host_sets() {
    require_sandbox!();
    let sdk = root().join("sdk/python");
    let uploads = std::env::temp_dir().join(format!("graphrt-sandbox-test-{}-uploads", std::process::id()));
    std::fs::create_dir_all(&uploads).expect("uploads");
    std::fs::write(uploads.join("in.txt"), "an upload").expect("upload");
    let other = std::env::temp_dir().join(format!("graphrt-sandbox-test-{}-not-uploads", std::process::id()));
    std::fs::create_dir_all(&other).expect("other");
    std::fs::write(other.join("in.txt"), "not granted").expect("file");
    let permissions = serde_json::json!({
        "env": ["GRAPHRT_PLUGIN_PROBE__UPLOADS_DIR"],
        "fs": {"read": [path_str(&sdk), "${GRAPHRT_PLUGIN_PROBE__UPLOADS_DIR}"]},
        "exec": false
    });
    let fixture =
        Fixture::new("fs-variable", permissions).host_var("GRAPHRT_PLUGIN_PROBE__UPLOADS_DIR", path_str(&uploads));
    assert_eq!(fixture.probe("enforce", "read", &path_str(&uploads.join("in.txt"))).expect("ran"), "ok:an upload");
    assert_eq!(fixture.probe("enforce", "read", &path_str(&other.join("in.txt"))).expect("ran"), "denied");
    let _ = std::fs::remove_dir_all(uploads);
    let _ = std::fs::remove_dir_all(other);
}

#[test]
fn a_relative_plugins_path_works() {
    require_sandbox!();
    let sdk = root().join("sdk/python");
    let fixture = Fixture::new("relative", serde_json::json!({"fs": {"read": [path_str(&sdk)]}, "exec": false}));
    // `--plugins plugins` run from the fixture's folder: the plugin's directory is a relative path.
    let output = Command::new(env!("CARGO_BIN_EXE_graphrt"))
        .current_dir(&fixture.dir)
        .args(["plugin", "run", "probe", "run", "--input", "what=read", "--input"])
        .arg(format!("arg={}", fixture.plugins.join("probe/data.txt").display()))
        .args(["--plugins", "plugins", "--no-default-plugins", "--plugin-sandbox", "enforce"])
        .env("HOME", &fixture.home)
        .env_remove("GRAPHRT_PLUGIN_PATH")
        .output()
        .expect("spawn graphrt");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("inside the plugin directory"));
}

/// The forwarders (and so the namespaces) that serve the graphrt process `graphrt_pid`.
fn forwarders_of(graphrt_pid: u32) -> usize {
    let marker = format!("graphrt-sandbox-{graphrt_pid}-proxy");
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| std::fs::read(entry.path().join("cmdline")).ok())
        .filter(|cmdline| {
            let text = String::from_utf8_lossy(cmdline);
            text.contains("__plugin-sandbox-forward") && text.contains(&marker)
        })
        .count()
}

#[test]
fn the_forwarder_and_the_namespace_end_with_the_plugin() {
    require_isolation!();
    let sdk = root().join("sdk/python");
    let fixture =
        Fixture::new("cleanup", serde_json::json!({"domains": ["example.com"], "fs": {"read": [path_str(&sdk)]}}));
    let mut child = Command::new(env!("CARGO_BIN_EXE_graphrt"))
        .args(["plugin", "run", "probe", "run", "--input", "what=nap", "--input", "arg=2"])
        .args(["--plugins", fixture.plugins.to_str().unwrap(), "--no-default-plugins", "--plugin-sandbox", "enforce"])
        .env("HOME", &fixture.home)
        .env_remove("GRAPHRT_PLUGIN_PATH")
        .env_remove("GRAPHRT_PLUGIN_SANDBOX_LEVEL")
        .env_remove("GRAPHRT_BWRAP")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn graphrt");
    let pid = child.id();
    // While the plugin runs its forwarder is there (the control: the check below can see one).
    let started = std::time::Instant::now();
    while forwarders_of(pid) == 0 && started.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(forwarders_of(pid), 1, "the forwarder never showed up");
    assert!(child.wait().expect("wait").success());
    // The plugin has ended: so must everything it left in the namespace, or `bwrap` would wait for it.
    let started = std::time::Instant::now();
    while forwarders_of(pid) > 0 && started.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(forwarders_of(pid), 0, "the forwarder outlived the plugin");
}

/// A graphrt run of the probe that the test controls (to kill it, or to give it a short timeout).
fn spawn_probe(fixture: &Fixture, what: &str, arg: &str, extra: &[&str]) -> std::process::Child {
    let mut command = Command::new(env!("CARGO_BIN_EXE_graphrt"));
    command.envs(fixture.host_env.iter().map(|(name, value)| (name, value)));
    command
        .args(["plugin", "run", "probe", "run", "--input", &format!("what={what}"), "--input", &format!("arg={arg}")])
        .args(extra)
        .args(["--plugins", fixture.plugins.to_str().unwrap(), "--no-default-plugins", "--plugin-sandbox", "enforce"])
        .env("HOME", &fixture.home)
        .env_remove("GRAPHRT_PLUGIN_PATH")
        .env_remove("GRAPHRT_PLUGIN_SANDBOX_LEVEL")
        .env_remove("GRAPHRT_BWRAP")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn graphrt")
}

/// The sandbox directories (`graphrt-sandbox-<pid>-*`) that graphrt process `pid` has in `tmp`.
fn sandbox_dirs_of(tmp: &Path, pid: u32) -> Vec<PathBuf> {
    let prefix = format!("graphrt-sandbox-{pid}-");
    std::fs::read_dir(tmp)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| entry.path())
        .collect()
}

/// The processes of the probe plugin whose folder is `plugin_dir`, wherever they run (their working directory is it).
fn plugin_processes(plugin_dir: &Path) -> usize {
    let wanted = std::fs::canonicalize(plugin_dir).expect("plugin dir");
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().chars().all(|c| c.is_ascii_digit()))
        .filter(|entry| std::fs::read_link(entry.path().join("cwd")).is_ok_and(|cwd| cwd == wanted))
        .filter(|entry| {
            std::fs::read(entry.path().join("cmdline")).is_ok_and(|c| String::from_utf8_lossy(&c).contains("plugin.py"))
        })
        .count()
}

fn assert_plugin_gone(plugin_dir: &Path, why: &str) {
    let started = std::time::Instant::now();
    while plugin_processes(plugin_dir) > 0 && started.elapsed() < std::time::Duration::from_secs(10) {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(plugin_processes(plugin_dir), 0, "{why}");
}

fn wait_for_forwarder(pid: u32) {
    let started = std::time::Instant::now();
    while forwarders_of(pid) == 0 && started.elapsed() < std::time::Duration::from_secs(10) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(forwarders_of(pid), 1, "the forwarder never showed up");
}

fn assert_forwarder_gone(pid: u32, why: &str) {
    let started = std::time::Instant::now();
    while forwarders_of(pid) > 0 && started.elapsed() < std::time::Duration::from_secs(10) {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(forwarders_of(pid), 0, "{why}");
}

#[test]
fn killing_graphrt_takes_the_plugin_and_its_namespace_with_it() {
    require_isolation!();
    let sdk = root().join("sdk/python");
    let fixture =
        Fixture::new("sigkill", serde_json::json!({"domains": ["example.com"], "fs": {"read": [path_str(&sdk)]}}));
    let mut child = spawn_probe(&fixture, "nap", "60", &[]);
    let pid = child.id();
    // The control: while graphrt runs, the plugin's namespace is there to be seen.
    wait_for_forwarder(pid);
    let plugin_dir = fixture.plugins.join("probe");
    let started = std::time::Instant::now();
    while plugin_processes(&plugin_dir) == 0 && started.elapsed() < std::time::Duration::from_secs(10) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(plugin_processes(&plugin_dir) >= 1, "the control did not see the plugin run");
    child.kill().expect("SIGKILL graphrt");
    let _ = child.wait();
    assert_forwarder_gone(pid, "the forwarder outlived a killed graphrt");
    assert_plugin_gone(&plugin_dir, "the plugin outlived a killed graphrt");
}

#[test]
fn a_timeout_leaves_nothing_of_the_plugin_behind() {
    require_isolation!();
    let sdk = root().join("sdk/python");
    let fixture =
        Fixture::new("timeout", serde_json::json!({"domains": ["example.com"], "fs": {"read": [path_str(&sdk)]}}));
    let mut child = spawn_probe(&fixture, "nap", "60", &["--timeout-ms", "1500"]);
    let pid = child.id();
    wait_for_forwarder(pid);
    let status = child.wait().expect("wait");
    assert!(!status.success(), "the call should have timed out");
    assert_forwarder_gone(pid, "the forwarder outlived the timeout of its call");
    assert_plugin_gone(&fixture.plugins.join("probe"), "the plugin outlived the timeout of its call");
}

#[test]
fn a_bwrap_that_does_not_isolate_is_not_taken_for_one() {
    use std::os::unix::fs::PermissionsExt;
    if !has_python() || !sandbox_works() {
        return;
    }
    let host = std::fs::read_to_string("/proc/net/dev").expect("host interfaces");
    if host.lines().skip(2).count() <= 1 {
        eprintln!("skipping: this host has only `lo`, a fake cannot be told from the real one");
        return;
    }
    let sdk = root().join("sdk/python");
    let permissions = serde_json::json!({"domains": ["example.com"], "fs": {"read": [path_str(&sdk)]}});
    let fixture = Fixture::new("fake-bwrap", permissions);
    let fake = fixture.dir.join("bwrap");
    std::fs::write(
        &fake,
        "#!/bin/sh\nwhile [ \"${1#-}\" != \"$1\" ]; do case \"$1\" in --bind) shift 3;; --proc|--dev) shift 2;; *) shift;; esac; done\nexec \"$@\"\n",
    )
    .expect("fake");
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("mode");
    let fixture = fixture.bwrap_at(path_str(&fake));
    let refused = fixture.probe("enforce", "proxy_env", "").unwrap_err();
    assert!(refused.contains("owned by root"), "{refused}");
}

#[test]
fn warn_says_why_bubblewrap_could_not_be_used_when_it_is_installed() {
    use std::os::unix::fs::PermissionsExt;
    if !has_python() || !sandbox_works() {
        return;
    }
    let sdk = root().join("sdk/python");
    let fixture =
        Fixture::new("broken-bwrap", serde_json::json!({"domains": ["example.com"], "fs": {"read": [path_str(&sdk)]}}));
    let broken = fixture.dir.join("bwrap");
    std::fs::write(&broken, "#!/bin/sh\necho 'bwrap: No permissions to create new namespace' >&2\nexit 1\n")
        .expect("broken");
    std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o755)).expect("mode");
    let fixture = fixture.bwrap_at(path_str(&broken));
    let output = fixture.graphrt("warn", &["plugin", "list"]);
    let text = String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr);
    assert!(text.contains("owned by root"), "the reason is missing: {text}");
    assert!(text.contains("apt install bubblewrap"), "{text}");
}

#[test]
fn a_folder_variable_cannot_grant_the_home_or_the_root() {
    require_sandbox!();
    let sdk = root().join("sdk/python");
    // `${HOME}` itself is not a folder variable of the plugin: the manifest does not load.
    let home_variable = Fixture::new(
        "var-home",
        serde_json::json!({"env": ["HOME"], "fs": {"read": [path_str(&sdk), "${HOME}"]}, "exec": false}),
    );
    let refused = home_variable.probe("enforce", "proxy_env", "").unwrap_err();
    assert!(refused.contains("not a folder variable"), "{refused}");
    // A well named variable whose value is the home (the graphrt run has HOME=fixture.home) is refused at start.
    let permissions = serde_json::json!({"env": ["GRAPHRT_PLUGIN_PROBE__WIDE_DIR"], "fs": {"read": [path_str(&sdk), "${GRAPHRT_PLUGIN_PROBE__WIDE_DIR}"]}, "exec": false});
    let probe = Fixture::new("var-wide", permissions);
    let wide = probe.dir.join("home");
    let fixture = probe.host_var("GRAPHRT_PLUGIN_PROBE__WIDE_DIR", path_str(&wide));
    let refused = fixture.probe("enforce", "read", &path_str(&fixture.home.join(".ssh/id_rsa"))).unwrap_err();
    assert!(refused.contains("your home"), "{refused}");
    // The control: a subfolder of that home is the normal case and works, and the key next to it stays unreadable.
    let uploads = fixture.home.join("uploads");
    std::fs::create_dir_all(&uploads).expect("uploads");
    std::fs::write(uploads.join("in.txt"), "an upload").expect("upload");
    let mut fixture = fixture;
    fixture.host_env = vec![("GRAPHRT_PLUGIN_PROBE__WIDE_DIR".to_owned(), path_str(&uploads))];
    assert_eq!(fixture.probe("enforce", "read", &path_str(&uploads.join("in.txt"))).expect("ran"), "ok:an upload");
    assert_eq!(fixture.probe("enforce", "read", &path_str(&fixture.home.join(".ssh/id_rsa"))).expect("ran"), "denied");
}

#[test]
fn a_symlink_in_the_plugin_folder_cannot_lead_the_grant_out_of_it() {
    require_sandbox!();
    let sdk = root().join("sdk/python");
    let fixture = Fixture::new("symlink", serde_json::json!({"fs": {"read": [path_str(&sdk), "data"]}, "exec": false}));
    let plugin = fixture.plugins.join("probe");
    std::fs::create_dir_all(plugin.join("plain-data")).expect("dir");
    let _ = std::fs::remove_file(plugin.join("data"));
    std::os::unix::fs::symlink(fixture.home.join(".ssh"), plugin.join("data")).expect("symlink");
    let key = path_str(&plugin.join("data/id_rsa"));
    let refused = fixture.probe("enforce", "read", &key).unwrap_err();
    assert!(refused.contains("symlink"), "{refused}");
    // The control: without the sandbox the same plugin reads the key through the link.
    assert_eq!(fixture.probe("off", "read", &key).expect("ran"), "ok:PRIVATE KEY");
}

#[test]
fn a_long_tmpdir_does_not_stop_a_plugin_with_domains() {
    require_isolation!();
    let sdk = root().join("sdk/python");
    let fixture =
        Fixture::new("long-tmp", serde_json::json!({"domains": ["example.com"], "fs": {"read": [path_str(&sdk)]}}));
    let long = fixture.dir.join("a".repeat(60)).join("b".repeat(60));
    std::fs::create_dir_all(&long).expect("long dir");
    let fixture = fixture.host_var("TMPDIR", path_str(&long));
    assert_eq!(fixture.probe("enforce", "proxy_env", "").expect("ran"), "http://127.0.0.1:3128");
}

#[test]
fn directories_a_killed_graphrt_left_are_removed_by_the_next_start_and_a_live_ones_are_not() {
    require_isolation!();
    let sdk = root().join("sdk/python");
    let permissions = serde_json::json!({"domains": ["example.com"], "fs": {"read": [path_str(&sdk)]}});
    let fixture = Fixture::new("leftovers", permissions);
    let tmp = fixture.dir.join("tmp");
    std::fs::create_dir_all(&tmp).expect("tmp");
    let fixture = fixture.host_var("TMPDIR", path_str(&tmp));

    // A graphrt that is killed while its plugin runs leaves its scratch and proxy directories.
    let mut killed = spawn_probe(&fixture, "nap", "60", &[]);
    let killed_pid = killed.id();
    wait_for_forwarder(killed_pid);
    killed.kill().expect("SIGKILL graphrt");
    let _ = killed.wait();
    assert_forwarder_gone(killed_pid, "the forwarder outlived a killed graphrt");
    assert!(!sandbox_dirs_of(&tmp, killed_pid).is_empty(), "the control found no left over directory");

    // A graphrt that is still running, at the time the next one starts: its directories must stay.
    let mut live = spawn_probe(&fixture, "nap", "4", &[]);
    let live_pid = live.id();
    wait_for_forwarder(live_pid);
    assert_eq!(fixture.probe("enforce", "proxy_env", "").expect("ran"), "http://127.0.0.1:3128");
    assert!(sandbox_dirs_of(&tmp, killed_pid).is_empty(), "the left over directories of a killed graphrt stayed");
    assert!(!sandbox_dirs_of(&tmp, live_pid).is_empty(), "a running graphrt lost its directories");
    assert!(live.wait().expect("wait").success());
    assert!(sandbox_dirs_of(&tmp, live_pid).is_empty(), "a graphrt that ended left its directories");
}

#[test]
fn another_programs_folder_variable_is_not_a_folder_variable_of_the_plugin() {
    require_sandbox!();
    let sdk = root().join("sdk/python");
    let nvm = std::env::temp_dir().join(format!("graphrt-sandbox-test-{}-nvm", std::process::id()));
    std::fs::create_dir_all(&nvm).expect("nvm");
    std::fs::write(nvm.join("secret.txt"), "not for the plugin").expect("file");
    // Names that another program defines, whatever the plugin is called (`AZURE_CONFIG_DIR` for a plugin `azure`), and
    // the namespace of another plugin: none of them is a folder variable of this one.
    for (name, why) in [
        ("NVM_DIR", "not a folder variable of graphrt"),
        ("CLAUDE_CONFIG_DIR", "not a folder variable of graphrt"),
        ("AZURE_CONFIG_DIR", "not a folder variable of graphrt"),
        ("PROBE_UPLOADS_DIR", "not a folder variable of graphrt"),
        ("GRAPHRT_PLUGIN_OTHER__UPLOADS_DIR", "must start with"),
        // The folder variable of `probe-files` is not the one of `probe`, which it begins with.
        ("GRAPHRT_PLUGIN_PROBE_FILES__UPLOADS_DIR", "must start with"),
        // The old shape, with one `_` after the name.
        ("GRAPHRT_PLUGIN_PROBE_UPLOADS_DIR", "not a folder variable of graphrt"),
    ] {
        let permissions =
            serde_json::json!({"env": [name], "fs": {"read": [path_str(&sdk), format!("${{{name}}}")]}, "exec": false});
        let mut fixture = Fixture::new("foreign-var", permissions);
        fixture.host_env = vec![(name.to_owned(), path_str(&nvm))];
        let refused = fixture.probe("enforce", "read", &path_str(&nvm.join("secret.txt"))).unwrap_err();
        assert!(refused.contains(why), "{name}: {refused}");
    }
    // The control: graphrt's namespace with the plugin's name grants the same folder.
    let permissions = serde_json::json!({"env": ["GRAPHRT_PLUGIN_PROBE__DATA_DIR"], "fs": {"read": [path_str(&sdk), "${GRAPHRT_PLUGIN_PROBE__DATA_DIR}"]}, "exec": false});
    let fixture = Fixture::new("own-var", permissions).host_var("GRAPHRT_PLUGIN_PROBE__DATA_DIR", path_str(&nvm));
    assert_eq!(
        fixture.probe("enforce", "read", &path_str(&nvm.join("secret.txt"))).expect("ran"),
        "ok:not for the plugin"
    );
    let _ = std::fs::remove_dir_all(nvm);
}

/// Wait for `child` at most `seconds`; kill it and fail when it takes longer (what a hang looks like).
fn finish_within(mut child: std::process::Child, seconds: u64, what: &str) -> std::process::ExitStatus {
    let started = std::time::Instant::now();
    while child.try_wait().expect("try_wait").is_none() && started.elapsed() <= std::time::Duration::from_secs(seconds)
    {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let finished = child.try_wait().expect("try_wait");
    if finished.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(finished.is_some(), "{what} did not finish in {seconds} seconds");
    finished.expect("finished")
}

#[test]
fn a_fifo_where_a_lock_should_be_cannot_stop_another_graphrt_from_starting() {
    require_isolation!();
    let sdk = root().join("sdk/python");
    let permissions = serde_json::json!({"domains": ["example.com"], "fs": {"read": [path_str(&sdk)]}});
    let fixture = Fixture::new("fifo", permissions);
    let tmp = fixture.dir.join("tmp");
    std::fs::create_dir_all(&tmp).expect("tmp");
    let fixture = fixture.host_var("TMPDIR", path_str(&tmp));

    // A directory a killed graphrt could have left, with a FIFO where its lock is, next to an ordinary leftover.
    let fifo_dir = tmp.join("graphrt-sandbox-999999-probe-0");
    std::fs::create_dir_all(&fifo_dir).expect("dir");
    let fifo = tmp.join("graphrt-sandbox-999999-probe-0.lock");
    let made = Command::new("mkfifo").arg(&fifo).status().expect("mkfifo");
    assert!(made.success());
    let stale_dir = tmp.join("graphrt-sandbox-999998-probe-0");
    std::fs::create_dir_all(&stale_dir).expect("dir");
    std::fs::write(tmp.join("graphrt-sandbox-999998-probe-0.lock"), "").expect("lock");
    let status = finish_within(spawn_probe(&fixture, "proxy_env", "", &[]), 30, "a start with a FIFO lock left over");
    assert!(status.success());
    // The control: the ordinary leftover went, the FIFO was not opened and nothing else of it was touched.
    assert!(!stale_dir.exists(), "the sweep did not run");
    assert!(fifo_dir.exists() && fifo.exists(), "a FIFO is not a lock to take or to remove");

    // And a plugin that does it from inside while it runs: its own scratch is the only place it can write.
    let attacker = spawn_probe(&fixture, "lock_attack", "", &[]);
    let attacker_pid = attacker.id();
    wait_for_forwarder(attacker_pid);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let status = finish_within(
        spawn_probe(&fixture, "proxy_env", "", &[]),
        30,
        "a start next to a plugin that attacks the lock",
    );
    assert!(status.success());
    let _ = finish_within(attacker, 30, "the attacking plugin");
}

// The display: a plugin that opens windows (a headed browser) needs the X server of the session.

/// An Xvfb server that lives as long as this value, on a display number it picked.
struct Xvfb {
    child: std::process::Child,
    display: String,
}

impl Xvfb {
    /// Start one, or `None` when this machine has no Xvfb.
    fn start() -> Option<Self> {
        use std::io::BufRead;
        let mut child = Command::new("Xvfb")
            .args(["-displayfd", "1", "-nolisten", "tcp", "-screen", "0", "800x600x24"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
        let number = line.trim();
        if number.is_empty() {
            let _ = child.kill();
            return None;
        }
        Some(Self { child, display: format!(":{number}") })
    }
}

impl Drop for Xvfb {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// An Xvfb server for a `display` test. A CI runner without Xvfb is a failure: the tests would pass by skipping.
fn xvfb_or_skip() -> Option<Xvfb> {
    let xvfb = Xvfb::start();
    if xvfb.is_none() {
        assert!(std::env::var_os("CI").is_none(), "Xvfb does not work on this CI runner");
        eprintln!("skipping: no Xvfb on this machine");
    }
    xvfb
}

/// The chromium the Playwright browsers cache holds, and the folder it lives in: what a browser plugin starts.
fn playwright_chromium() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let cache = PathBuf::from(home).join(".cache/ms-playwright");
    let mut found: Vec<PathBuf> = std::fs::read_dir(cache)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("chromium-")))
        .map(|path| path.join("chrome-linux64"))
        .filter(|dir| dir.join("chrome").is_file() && dir.join("chrome_crashpad_handler").is_file())
        .collect();
    found.sort();
    found.pop()
}

fn has_program(name: &str) -> bool {
    Command::new("which").arg(name).output().is_ok_and(|o| o.status.success())
}

/// The permissions of a plugin that opens a window on the display, with the probe's SDK readable.
fn display_permissions(extra_exec: &[&str]) -> serde_json::Value {
    let sdk = root().join("sdk/python");
    serde_json::json!({"fs": {"read": [path_str(&sdk)]}, "exec": extra_exec, "display": true})
}

#[test]
fn a_plugin_reaches_the_display_only_when_it_declares_it() {
    require_sandbox!();
    let Some(xvfb) = xvfb_or_skip() else { return };
    let sdk = root().join("sdk/python");
    let without = Fixture::new("display-none", serde_json::json!({"fs": {"read": [path_str(&sdk)]}, "exec": false}))
        .host_var("DISPLAY", xvfb.display.clone());
    assert_eq!(without.probe("enforce", "x11", &xvfb.display).expect("graphrt ran"), "denied");
    assert_eq!(without.probe("enforce", "display_env", "").expect("graphrt ran"), "ok:none");
    // The control: without the sandbox the same probe is let in, so the refusal above is the sandbox's.
    assert_eq!(without.probe("off", "x11", &xvfb.display).expect("graphrt ran"), "ok:accepted");

    let with = Fixture::new("display-yes", display_permissions(&[])).guard().host_var("DISPLAY", xvfb.display.clone());
    assert_eq!(with.probe("enforce", "x11", &xvfb.display).expect("graphrt ran"), "ok:accepted");
    // The plugin is told which server, and nothing else of the session.
    assert_eq!(with.probe("enforce", "display_env", "").expect("graphrt ran"), format!("ok:DISPLAY={}", xvfb.display));
    // A display is not a way to the rest of the files or the network.
    let key = path_str(&with.home.join(".ssh/id_rsa"));
    assert_eq!(with.probe("enforce", "read", &key).expect("graphrt ran"), "denied");
    assert_eq!(with.probe("enforce", "direct", "127.0.0.1:9").expect("graphrt ran"), "denied");
}

#[test]
fn the_display_comes_from_the_session_graphrt_runs_in_and_not_from_the_manifest() {
    require_sandbox!();
    let Some(xvfb) = xvfb_or_skip() else { return };
    // Another display number is another socket: the plugin that asks for the one in its environment cannot use it.
    let other = format!(":{}", xvfb.display.trim_start_matches(':').parse::<u32>().expect("number") + 40);
    let fixture =
        Fixture::new("display-other", display_permissions(&[])).guard().host_var("DISPLAY", xvfb.display.clone());
    assert_eq!(fixture.probe("enforce", "x11", &other).expect("graphrt ran"), "error:2", "no such socket");
    // A remote server is not allowed, and the plugin is not given the variable.
    let remote =
        Fixture::new("display-remote", display_permissions(&[])).guard().host_var("DISPLAY", "server:0".into());
    assert_eq!(remote.probe("enforce", "display_env", "").expect("graphrt ran"), "ok:none");
    // Nothing in the environment: nothing to give, and `plugin list` says why.
    let nothing = Fixture::new("display-nothing", display_permissions(&[])).guard();
    let listed = nothing.graphrt("warn", &["plugin", "list"]);
    let text = format!("{}{}", String::from_utf8_lossy(&listed.stdout), String::from_utf8_lossy(&listed.stderr));
    assert!(text.contains("no DISPLAY or WAYLAND_DISPLAY"), "{text}");
    assert!(text.contains("it can see every window of that server"), "{text}");
}

#[test]
fn enforce_asks_for_landlock_9_or_the_guard_level_and_a_kernel_that_has_it_pins_the_socket() {
    require_sandbox!();
    let Some(xvfb) = xvfb_or_skip() else { return };
    let dir = std::env::temp_dir().join(format!("graphrt-sandbox-test-{}-display-sock", std::process::id()));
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
    let auto = Fixture::new("display-enforce", display_permissions(&[])).host_var("DISPLAY", xvfb.display.clone());
    match auto.probe("enforce", "x11", &xvfb.display) {
        // A kernel without Landlock 9 cannot say which sockets: `enforce` says no, and what to do about it.
        Err(refusal) => {
            assert!(refusal.contains("needs Landlock 9"), "{refusal}");
            assert!(refusal.contains("--plugin-sandbox-level guard"), "{refusal}");
            // `warn` runs it, with the gap said next to the plugin.
            assert_eq!(auto.probe("warn", "x11", &xvfb.display).expect("warn runs it"), "ok:accepted");
            let listed = auto.graphrt("warn", &["plugin", "list"]);
            let text =
                format!("{}{}", String::from_utf8_lossy(&listed.stdout), String::from_utf8_lossy(&listed.stderr));
            assert!(text.contains("this kernel cannot say which Unix sockets a plugin may connect to"), "{text}");
        }
        // A kernel that has it: the display's socket, and no other.
        Ok(result) => {
            assert_eq!(result, "ok:accepted");
            assert_eq!(auto.probe("enforce", "unix_socket", &path_str(&path)).expect("graphrt ran"), "denied");
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_headed_chromium_opens_its_window_in_the_sandbox_and_not_without_the_display() {
    require_sandbox!();
    let Some(chromium) = playwright_chromium() else {
        eprintln!("skipping: no Playwright chromium in ~/.cache/ms-playwright");
        return;
    };
    let Some(xvfb) = xvfb_or_skip().filter(|_| has_program("xwininfo")) else {
        eprintln!("skipping: no xwininfo");
        return;
    };
    let chrome = path_str(&chromium.join("chrome"));
    let handler = path_str(&chromium.join("chrome_crashpad_handler"));
    let mut permissions = display_permissions(&[&chrome, &handler, "xwininfo"]);
    permissions["fs"]["read"].as_array_mut().expect("read list").push(serde_json::json!(path_str(&chromium)));
    let fixture = Fixture::new("chromium", permissions.clone()).guard().host_var("DISPLAY", xvfb.display.clone());
    let spec = format!("{chrome}|");
    assert_eq!(fixture.probe("enforce", "chrome", &spec).expect("graphrt ran"), "ok:window");

    // The same plugin without `display` gets no window: this is what a manifest that only declares fs and exec did.
    permissions["display"] = serde_json::json!(false);
    let without = Fixture::new("chromium-none", permissions).guard().host_var("DISPLAY", xvfb.display.clone());
    let result = without.probe("enforce", "chrome", &spec).expect("graphrt ran");
    assert!(result.starts_with("ok:exited:") || result.starts_with("ok:no window"), "{result}");
}

#[test]
fn without_bubblewrap_the_display_is_still_allowed_and_plugin_list_says_what_is_missing() {
    require_sandbox!();
    let Some(xvfb) = xvfb_or_skip() else { return };
    let fixture = Fixture::new("display-nobwrap", display_permissions(&[]))
        .guard()
        .bwrap_at("/nonexistent/bwrap")
        .host_var("DISPLAY", xvfb.display.clone());
    assert_eq!(fixture.probe("enforce", "x11", &xvfb.display).expect("graphrt ran"), "ok:accepted");
    let listed = fixture.graphrt("warn", &["plugin", "list"]);
    let text = format!("{}{}", String::from_utf8_lossy(&listed.stdout), String::from_utf8_lossy(&listed.stderr));
    assert!(text.contains("cannot read their own `/proc` entry"), "{text}");
}
