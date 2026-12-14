//! The isolated tier: a plugin that declares `permissions.domains` runs in a network namespace of its own.
//!
//! The guard tier (Landlock and seccomp, see [`super::linux`]) limits a plugin to one TCP *port*, the proxy's, on any
//! address, so a hostile plugin can reach whatever listens on that port elsewhere. A network namespace has no such
//! gap: nothing outside it is reachable, whatever the plugin does, and its only way out is the one made for it:
//!
//! ```text
//! plugin ──TCP 127.0.0.1:3128──> forwarder ──Unix socket──> graphrt's proxy ──CONNECT host:port──> declared hosts
//!        (inside the namespace)               (a private directory of the host)
//! ```
//!
//! `bwrap` (bubblewrap) makes the namespaces (net, pid, ipc, uts) and shows the same file system, with a fresh `/proc`
//! (the host's processes are not there) and `/dev`. The helper starts inside it, starts the forwarder, confines itself
//! as in the guard tier and runs the plugin. Landlock and seccomp stay on top, so the isolated tier is the guard plus
//! the namespace, never less.
//!
//! The forwarder is a copy of this executable that listens before it confines itself and then only keeps the right to
//! use the proxy's socket: a plugin that took it over would gain what the proxy already allows.

use std::convert::Infallible;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// The first argument of the forwarder process.
pub const FORWARD_ARG: &str = "__plugin-sandbox-forward";

/// The port the forwarder listens on, inside the namespace (which has nothing else on it).
pub const FORWARD_PORT: u16 = 3128;

/// Connections the forwarder carries at once.
const MAX_CONNECTIONS: usize = 64;

/// How often the forwarder looks whether the plugin it serves is still there.
const PARENT_POLL: Duration = Duration::from_millis(100);

/// How long the probe of `bwrap` may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// The variable that names another `bwrap`, or something that does not exist to turn the isolated tier off.
pub const BWRAP_ENV: &str = "GRAPHRT_BWRAP";

/// A `bwrap` that was seen to make the namespaces here.
#[derive(Clone, Debug)]
pub struct Bwrap {
    path: PathBuf,
}

impl Bwrap {
    /// The program to start.
    pub fn program(&self) -> &Path {
        &self.path
    }

    /// The arguments that put the command after them in the namespaces (network, pid, ipc, uts).
    pub fn args(&self) -> Vec<OsString> {
        self.args_for(true)
    }

    /// The arguments for the namespaces of a plugin that has a network of its own (`network`) or shares the host's
    /// (`permissions.display` without `domains`: it is in a pid namespace for its own `/proc`, not for the network).
    pub fn args_for(&self, network: bool) -> Vec<OsString> {
        let net: &[&str] = if network { &["--unshare-net"] } else { &[] };
        net.iter()
            .copied()
            .chain([
                "--unshare-pid",
                "--unshare-ipc",
                "--unshare-uts",
                // The plugin and everything in the namespace die with graphrt, however graphrt ends (SIGKILL, a
                // timeout that ends the process, an OOM kill): without it they would live on, hold the folders
                // they were granted and outlast every limit.
                "--die-with-parent",
                // No controlling terminal to inject keystrokes into.
                "--new-session",
                "--bind",
                "/",
                "/",
                "--proc",
                "/proc",
                "--dev",
                "/dev",
            ])
            .map(OsString::from)
            .collect()
    }
}

/// Whether this machine can run a plugin in a network namespace: found once, then remembered.
///
/// `Err` says why not and how to fix it.
pub fn detect() -> &'static Result<Bwrap, String> {
    static FOUND: OnceLock<Result<Bwrap, String>> = OnceLock::new();
    FOUND.get_or_init(|| find_and_probe(std::env::var_os(BWRAP_ENV).as_deref()))
}

const INSTALL: &str = "install it with `apt install bubblewrap` (Debian, Ubuntu), `dnf install bubblewrap` (Fedora, RHEL), \
     `apk add bubblewrap` (Alpine) or `pacman -S bubblewrap` (Arch), or run with `--plugin-sandbox-level guard` to \
     accept that `domains` only keeps an honest plugin to its hosts";

/// Where `bwrap` is looked for: the system's own directories, never `PATH` (a directory the user or a project can
/// write to would be a way to put another program in its place).
const SYSTEM_DIRS: [&str; 3] = ["/usr/bin", "/bin", "/usr/local/bin"];

fn find_and_probe(explicit: Option<&std::ffi::OsStr>) -> Result<Bwrap, String> {
    let found = match explicit {
        // The operator's own choice, held to the rule of the system's own: an absolute path to a file owned by root
        // that nobody else can write. Anything else (a script in a home directory, a file of a project) is not what
        // decides whether a plugin is confined, and a probe that passes once proves nothing about the next start.
        Some(path) => {
            let path = PathBuf::from(path);
            // The real file, found once and used as it is: a link in a folder the person can write could be pointed
            // elsewhere between the probe and a start. Every folder above it must be root's and closed too.
            let real = if path.is_absolute() { std::fs::canonicalize(&path).ok() } else { None };
            match real {
                Some(real) if trusted_file(&real) && ancestors_trusted(&real) => Some(real),
                _ => {
                    return Err(format!(
                        "`{BWRAP_ENV}` is `{}`, which is not an absolute path to a file owned by root that nobody else \
                         can write, in folders that are root's and closed too: it is not used. {INSTALL}",
                        path.display()
                    ));
                }
            }
        }
        None => locate(&SYSTEM_DIRS.map(PathBuf::from)),
    };
    let Some(program) = found else {
        return Err(format!(
            "`domains` needs a network namespace for a boundary the plugin cannot get around, and bubblewrap (`bwrap`) \
             is not installed: {INSTALL}"
        ));
    };
    probe(&program).map(|()| Bwrap { path: program })
}

/// Every folder above `path` is owned by root and cannot be written by others.
fn ancestors_trusted(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    path.ancestors().skip(1).all(|dir| {
        std::fs::metadata(dir).is_ok_and(|meta| meta.is_dir() && meta.uid() == 0 && meta.mode() & 0o022 == 0)
    })
}

/// A regular file owned by root that no one but root can write.
fn trusted_file(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.uid() == 0 && meta.mode() & 0o022 == 0)
}

/// `bwrap` in the first of `dirs` that has one owned by root that nobody else can write to.
fn locate(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().map(|dir| dir.join("bwrap")).find(|path| trusted_file(path))
}

/// The program that lists the network interfaces: what the probe asks the namespace.
fn interface_lister() -> Option<PathBuf> {
    ["/usr/bin/cat", "/bin/cat"].into_iter().map(PathBuf::from).find(|p| p.is_file())
}

/// Whether the text of `/proc/net/dev` lists the loopback interface and nothing else: a namespace of its own.
fn only_loopback(net_dev: &str) -> bool {
    let names: Vec<&str> = net_dev.lines().skip(2).filter_map(|line| line.split(':').next()).map(str::trim).collect();
    names == ["lo"]
}

/// Start `cat /proc/net/dev` in the namespaces, as the real start would, and require what only a network namespace
/// of its own shows: the loopback interface and nothing else. A program called `bwrap` that does not isolate (a
/// script that drops the flags and runs the command) fails here.
fn probe(bwrap: &Path) -> Result<(), String> {
    let lister = interface_lister().ok_or("no `cat` program to probe bubblewrap with")?;
    let mut command = std::process::Command::new(bwrap);
    command
        .args(Bwrap { path: bwrap.to_path_buf() }.args())
        .arg(&lister)
        .arg("/proc/net/dev")
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command.spawn().map_err(|e| format!("cannot run `{}`: {e}", bwrap.display()))?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < PROBE_TIMEOUT => std::thread::sleep(Duration::from_millis(5)),
            Ok(None) => {
                // The probe is ours: kill it, the answer is "not usable".
                let _killed = child.kill();
                let _reaped = child.wait();
                return Err(format!("`{}` did not finish its probe in {PROBE_TIMEOUT:?}", bwrap.display()));
            }
            Err(e) => return Err(format!("cannot wait for `{}`: {e}", bwrap.display())),
        }
    };
    let (mut stdout, mut stderr) = (String::new(), String::new());
    if let Some(mut pipe) = child.stdout.take() {
        let _read = std::io::Read::read_to_string(&mut pipe, &mut stdout);
    }
    if let Some(mut pipe) = child.stderr.take() {
        let _read = std::io::Read::read_to_string(&mut pipe, &mut stderr);
    }
    if status.success() {
        if only_loopback(&stdout) {
            return Ok(());
        }
        return Err(format!(
            "`{}` ran the probe but did not give it a network namespace of its own (it saw more than the loopback \
             interface), so it is not used. {INSTALL}",
            bwrap.display()
        ));
    }
    let reason: String = stderr.lines().next().unwrap_or("it failed without a message").chars().take(200).collect();
    Err(format!(
        "bubblewrap (`{}`) cannot make a network namespace here ({reason}). User namespaces may be off: on Ubuntu 24.04 \
         AppArmor restricts them (the `bwrap-userns-restrict` profile of the bubblewrap package allows `bwrap`, \
         `sysctl kernel.apparmor_restrict_unprivileged_userns=0` allows everyone), in a container they need a seccomp \
         profile that allows them. Or run with `--plugin-sandbox-level guard` to accept that `domains` only keeps an \
         honest plugin to its hosts",
        bwrap.display()
    ))
}

/// Start the forwarder (a copy of this executable) and wait until it listens. Called by the helper, inside the
/// namespace, before it confines itself.
///
/// @throws String - The forwarder did not start.
pub fn start_forwarder(socket: &Path) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| format!("cannot find its own executable: {e}"))?;
    let mut child = std::process::Command::new(me)
        .arg(FORWARD_ARG)
        .arg(socket)
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .spawn()
        .map_err(|e| format!("cannot start the network forwarder: {e}"))?;
    let stdout = child.stdout.take().ok_or("no pipe to the network forwarder")?;
    let mut line = String::new();
    BufReader::new(stdout).read_line(&mut line).map_err(|e| format!("network forwarder: {e}"))?;
    if line.trim() == "ready" {
        // It lives on in the namespace and ends with it.
        return Ok(());
    }
    Err("the network forwarder did not start".to_owned())
}

/// The forwarder: listen on `127.0.0.1:FORWARD_PORT`, give up every right but the proxy's socket, say `ready`, and
/// carry each connection to the proxy.
///
/// @throws String - It could not listen or confine itself.
pub fn run_forwarder(socket: &Path) -> Result<Infallible, String> {
    let listener =
        TcpListener::bind(("127.0.0.1", FORWARD_PORT)).map_err(|e| format!("cannot listen on 127.0.0.1: {e}"))?;
    let dir = socket.parent().ok_or("the proxy socket has no directory")?;
    super::linux::apply_forwarder(dir)?;
    let mut stdout = std::io::stdout();
    writeln!(stdout, "ready").and_then(|()| stdout.flush()).map_err(|e| format!("cannot say ready: {e}"))?;
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    // The plugin is the parent of this process (the helper became it): when it ends, the forwarder has nothing
    // to carry for and must end too, or the namespace (and `bwrap`) would wait for it forever.
    let parent = std::os::unix::process::parent_id();
    listener.set_nonblocking(true).map_err(|e| format!("cannot poll the listener: {e}"))?;
    loop {
        if std::os::unix::process::parent_id() != parent {
            std::process::exit(0);
        }
        let Ok((client, _)) = listener.accept() else {
            // Nothing to accept yet, or out of descriptors: wait instead of spinning.
            std::thread::sleep(PARENT_POLL);
            continue;
        };
        // The connection is blocking again for the copy threads.
        if client.set_nonblocking(false).is_err() {
            continue;
        }
        if ACTIVE.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            ACTIVE.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let socket = socket.to_path_buf();
        std::thread::spawn(move || {
            bridge(client, &socket);
            ACTIVE.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

/// Copy bytes both ways between a plugin's connection and the proxy until one side closes.
fn bridge(client: TcpStream, socket: &Path) {
    let Ok(upstream) = UnixStream::connect(socket) else { return };
    let (Ok(mut client_in), Ok(mut upstream_out)) = (client.try_clone(), upstream.try_clone()) else { return };
    let (mut client, mut upstream) = (client, upstream);
    let to_proxy = std::thread::spawn(move || {
        let _copied = std::io::copy(&mut client_in, &mut upstream_out);
        let _closed = upstream_out.shutdown(Shutdown::Write);
    });
    let _copied = std::io::copy(&mut upstream, &mut client);
    let _closed = client.shutdown(Shutdown::Write);
    let _joined = to_proxy.join();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_bwrap_says_how_to_install_it() {
        let missing = std::ffi::OsString::from("/nonexistent/bwrap");
        let error = find_and_probe(Some(&missing)).unwrap_err();
        assert!(error.contains("apt install bubblewrap"), "{error}");
        assert!(error.contains("--plugin-sandbox-level guard"), "{error}");
    }

    #[test]
    fn a_bwrap_that_fails_says_why_and_what_to_try() {
        // `false` stands in for a bwrap that cannot make the namespaces.
        let Some(program) = ["/usr/bin/false", "/bin/false"].into_iter().map(PathBuf::from).find(|p| p.is_file())
        else {
            return;
        };
        let error = probe(&program).unwrap_err();
        assert!(error.contains("cannot make a network namespace"), "{error}");
        assert!(error.contains("apparmor_restrict_unprivileged_userns"), "{error}");
    }

    #[test]
    fn the_namespace_arguments_hide_the_network_and_the_host_processes() {
        let args = Bwrap { path: PathBuf::from("/usr/bin/bwrap") }.args();
        let args: Vec<_> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        for needed in ["--unshare-net", "--unshare-pid", "--proc", "--die-with-parent", "--new-session"] {
            assert!(args.iter().any(|a| a == needed), "{needed} in {args:?}");
        }
    }

    #[test]
    fn only_the_loopback_interface_is_a_namespace_of_its_own() {
        let header = "Inter-|   Receive\n face |bytes\n";
        assert!(only_loopback(&format!("{header}    lo: 0 0 0\n")));
        assert!(!only_loopback(&format!("{header}    lo: 0 0 0\n  eth0: 1 1 1\n")));
        assert!(!only_loopback(header));
        assert!(!only_loopback(""));
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("graphrt-isolate-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn a_bwrap_that_does_not_isolate_is_not_used_by_the_probe() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("fake");
        // Drops the flags and runs the command in the host's own namespaces.
        let fake = dir.join("bwrap");
        std::fs::write(
            &fake,
            "#!/bin/sh\nwhile [ \"${1#-}\" != \"$1\" ]; do case \"$1\" in --bind) shift 3;; --proc|--dev) shift 2;; *) shift;; esac; done\nexec \"$@\"\n",
        )
        .expect("fake");
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("mode");
        // The control: it does run the probe's program, so only the proof of the namespace turns it down.
        let host = std::fs::read_to_string("/proc/net/dev").expect("host interfaces");
        if only_loopback(&host) {
            return; // a host with `lo` only cannot tell the difference
        }
        let error = probe(&fake).unwrap_err();
        assert!(error.contains("did not give it a network namespace"), "{error}");
        // And `GRAPHRT_BWRAP` does not take it either: it is the person's file, not root's.
        let error = find_and_probe(Some(fake.as_os_str())).unwrap_err();
        assert!(error.contains("owned by root"), "{error}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bwrap_is_looked_for_in_system_directories_owned_by_root_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("locate");
        let planted = dir.join("bwrap");
        std::fs::write(&planted, "#!/bin/sh\n").expect("planted");
        std::fs::set_permissions(&planted, std::fs::Permissions::from_mode(0o755)).expect("mode");
        // Owned by the person running the tests, not by root: not trusted.
        assert_eq!(locate(std::slice::from_ref(&dir)), None);
        // A relative path in `GRAPHRT_BWRAP` is not a place either, and neither is a file of the person's own.
        assert!(find_and_probe(Some(std::ffi::OsStr::new("bwrap"))).is_err());
        assert!(find_and_probe(Some(planted.as_os_str())).unwrap_err().contains("owned by root"));
        // A link in the person's folder to a file of the person's own is refused as well.
        let link = dir.join("link");
        std::os::unix::fs::symlink(&planted, &link).expect("link");
        assert!(find_and_probe(Some(link.as_os_str())).unwrap_err().contains("owned by root"));
        // The control: root's own bwrap (when there is one) is accepted by the same rule, also through a link, and what
        // is kept is the real file and not the link.
        if let Some(system) = locate(&SYSTEM_DIRS.map(PathBuf::from)) {
            assert!(trusted_file(&system));
            let to_system = dir.join("to-system");
            std::os::unix::fs::symlink(&system, &to_system).expect("link");
            if let Ok(found) = find_and_probe(Some(to_system.as_os_str())) {
                assert_eq!(found.program(), std::fs::canonicalize(&system).expect("real"));
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A program that connects to a TCP port and says whether it did.
    fn bash() -> Option<PathBuf> {
        ["/usr/bin/bash", "/bin/bash"].into_iter().map(PathBuf::from).find(|p| p.is_file())
    }

    #[test]
    fn a_network_namespace_reaches_no_server_of_the_host_and_the_control_does() {
        let Some(bash) = bash() else { return };
        let bwrap = match detect() {
            Ok(bwrap) => bwrap,
            Err(why) => {
                assert!(std::env::var_os("CI").is_none(), "bubblewrap does not work on this CI runner: {why}");
                eprintln!("skipping: {why}");
                return;
            }
        };
        let server = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = server.local_addr().expect("addr").port();
        std::thread::spawn(move || for _connection in server.incoming() {});
        let connect = format!("exec 3<>/dev/tcp/127.0.0.1/{port}");
        // The control: the same command, without the namespace, reaches the host's server.
        let open = std::process::Command::new(&bash).args(["-c", &connect]).status().expect("bash");
        assert!(open.success(), "the control could not connect");
        // In the namespace the host's loopback is not there, whatever the process does.
        let closed = std::process::Command::new(bwrap.program())
            .args(bwrap.args())
            .arg(&bash)
            .args(["-c", &connect])
            .output()
            .expect("bwrap");
        assert!(!closed.status.success(), "a process in the namespace reached the host's server");
    }

    #[test]
    fn a_network_namespace_has_none_of_the_hosts_abstract_sockets_and_the_control_has() {
        use std::os::linux::net::SocketAddrExt;
        let Some(python) = ["/usr/bin/python3", "/bin/python3"].into_iter().map(PathBuf::from).find(|p| p.is_file())
        else {
            eprintln!("skipping: no python3 to connect with");
            return;
        };
        let bwrap = match detect() {
            Ok(bwrap) => bwrap,
            Err(why) => {
                assert!(std::env::var_os("CI").is_none(), "bubblewrap does not work on this CI runner: {why}");
                eprintln!("skipping: {why}");
                return;
            }
        };
        let name = format!("graphrt-test-netns-{}", std::process::id());
        let address = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes()).expect("address");
        let listener = std::os::unix::net::UnixListener::bind_addr(&address).expect("bind");
        std::thread::spawn(move || for _connection in listener.incoming() {});
        let script = format!("import socket; s = socket.socket(socket.AF_UNIX); s.connect('\\0{name}')");
        let control = std::process::Command::new(&python).args(["-c", &script]).output().expect("python3");
        assert!(
            control.status.success(),
            "the control could not connect: {}",
            String::from_utf8_lossy(&control.stderr)
        );
        // `args_for(true)` is the namespace of a plugin with `display` and no network.
        let closed = std::process::Command::new(bwrap.program())
            .args(bwrap.args_for(true))
            .arg(&python)
            .args(["-c", &script])
            .output()
            .expect("bwrap");
        assert!(!closed.status.success(), "a process in the namespace reached the host's abstract socket");
        // The same, with the network left to the host (`network: true`): the socket is reachable, which the listing warns of.
        let shared = std::process::Command::new(bwrap.program())
            .args(bwrap.args_for(false))
            .arg(&python)
            .args(["-c", &script])
            .output()
            .expect("bwrap");
        assert!(
            shared.status.success(),
            "without a network namespace the abstract socket is shared: {}",
            String::from_utf8_lossy(&shared.stderr)
        );
    }
}
