//! The Linux confinement: Landlock for files and TCP, seccomp for what Landlock
//! does not cover (UDP and other sockets, debugging other processes, the kernel's
//! own interfaces). Both are inherited by every process the plugin starts and
//! cannot be lifted.
//!
//! Applied by the helper (`graphrt __plugin-sandbox-exec`) to itself, right before
//! it runs the plugin.

use landlock::{
    ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, NetPort, PathBeneath, PathFd, Ruleset, RulesetAttr,
    RulesetCreatedAttr, RulesetStatus, Scope,
};
use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter, SeccompRule,
};
use std::collections::BTreeMap;

use std::path::Path;

use super::plan::{Net, Plan};

/// File rules need Landlock 1 (Linux 5.13). The newest rights this crate version knows
/// are asked for too, best effort: a kernel that has them (connecting to Unix sockets by
/// path, ioctls on devices) restricts them, an older one does not.
const FS_ABI: ABI = ABI::V9;
/// Rules on TCP ports need Landlock 4 (Linux 6.7).
const NET_ABI: ABI = ABI::V4;
/// Connecting to a Unix socket by path is a Landlock right from version 9 (Linux 7.0). Before it
/// seccomp refuses `socket(AF_UNIX)` instead, so a plugin cannot reach `docker.sock` or a D-Bus bus.
const UNIX_ABI: ABI = ABI::V9;
/// The Landlock version that can say which Unix sockets by path a process may connect to, for messages.
pub const UNIX_SOCKET_ABI: u8 = UNIX_ABI as u8;
/// Scopes (no signals or abstract sockets outside the sandbox) need Landlock 6 (Linux 6.12).
const SCOPE_ABI: ABI = ABI::V6;
/// The same version as a number, for messages and the decision whether a scope can be set.
pub const SCOPE_SOCKET_ABI: u8 = SCOPE_ABI as u8;

/// What this machine's kernel can enforce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Support {
    /// The Landlock version of the kernel, 0 when it has none.
    pub landlock: u8,
    /// Whether seccomp filters can be built for this CPU.
    pub seccomp: bool,
}

impl Support {
    /// Look at the running kernel.
    pub fn detect() -> Self {
        // Asking strictly for a right the kernel lacks fails: that tells how much it supports.
        let supported = |ask: &dyn Fn(Ruleset) -> Result<Ruleset, landlock::RulesetError>| {
            ask(Ruleset::default().set_compatibility(CompatLevel::HardRequirement)).and_then(|r| r.create()).is_ok()
        };
        let landlock = if supported(&|r| r.handle_access(AccessFs::from_all(UNIX_ABI))) {
            UNIX_ABI as u8
        } else if supported(&|r| r.scope(Scope::from_all(SCOPE_ABI))) {
            SCOPE_ABI as u8
        } else if supported(&|r| r.handle_access(AccessNet::from_all(NET_ABI))) {
            NET_ABI as u8
        } else if supported(&|r| r.handle_access(AccessFs::from_all(ABI::V3))) {
            ABI::V3 as u8
        } else if supported(&|r| r.handle_access(AccessFs::from_all(ABI::V1))) {
            ABI::V1 as u8
        } else {
            0
        };
        let seccomp = seccompiler::TargetArch::try_from(std::env::consts::ARCH).is_ok();
        Self { landlock, seccomp }
    }

    /// Why files cannot be confined, if so.
    pub fn files(&self) -> Result<(), String> {
        if self.landlock == 0 {
            return Err(
                "the kernel has no Landlock (needs Linux 5.13 with the landlock security module enabled)".into()
            );
        }
        if !self.seccomp {
            return Err(format!("no seccomp filter for {}", std::env::consts::ARCH));
        }
        Ok(())
    }

    /// Why TCP cannot be limited to a proxy, if so.
    pub fn proxy(&self) -> Result<(), String> {
        self.files()?;
        if self.landlock < NET_ABI as u8 {
            return Err(format!(
                "limiting connections to domains needs Landlock {} (Linux 6.7), this kernel has {}",
                NET_ABI as u8, self.landlock
            ));
        }
        Ok(())
    }
}

/// Confine the calling process (and so what it starts) to `plan`.
///
/// @throws String - The confinement could not be fully applied: the caller must not run the plugin.
pub fn apply(plan: &Plan) -> Result<(), String> {
    let support = Support::detect();
    check_support(plan, &support)?;
    restrict_with_landlock(plan, &support)?;
    install_seccomp(&plan.net, support.landlock, plan.unix)
}

/// Whether this kernel can enforce `plan`. A plugin in a network namespace (`plan.forward`) has nothing to reach but
/// the forwarder, so it does not need Landlock's TCP port rule (Linux 6.7): the namespace is the boundary there.
///
/// @throws String - Why not.
fn check_support(plan: &Plan, support: &Support) -> Result<(), String> {
    match plan.net {
        Net::Proxy { .. } if plan.forward.is_none() => support.proxy(),
        _ => support.files(),
    }
}

/// Confine the network forwarder of an isolated plugin: from now on it may use what is in `socket_dir` (the
/// proxy's Unix socket) and nothing else, no new TCP connection or listener either. It keeps the listener
/// it already has.
///
/// @throws String - The confinement could not be fully applied.
pub fn apply_forwarder(socket_dir: &Path) -> Result<(), String> {
    let support = Support::detect();
    support.files()?;
    let mut ruleset =
        Ruleset::default().handle_access(AccessFs::from_all(FS_ABI)).map_err(|e| format!("landlock: {e}"))?;
    if support.landlock >= NET_ABI as u8 {
        ruleset = ruleset.handle_access(AccessNet::from_all(NET_ABI)).map_err(|e| format!("landlock: {e}"))?;
    }
    let ruleset = ruleset.create().map_err(|e| format!("landlock: {e}"))?;
    let fd = PathFd::new(socket_dir).map_err(|e| format!("landlock: {}: {e}", socket_dir.display()))?;
    let status = ruleset
        .add_rule(PathBeneath::new(fd, AccessFs::from_all(FS_ABI)))
        .map_err(|e| format!("landlock: {e}"))?
        .restrict_self()
        .map_err(|e| format!("landlock: {e}"))?;
    match status.ruleset {
        RulesetStatus::NotEnforced => Err("landlock: the kernel did not enforce the forwarder's rules".to_owned()),
        RulesetStatus::FullyEnforced | RulesetStatus::PartiallyEnforced => Ok(()),
    }
}

/// What the process may not reach outside itself: other processes' signals and the host's abstract Unix sockets. A
/// plugin with `permissions.display` outside a network namespace keeps the second one open: X11 clients (libxcb) try
/// the server's abstract socket first and give up on any error but "not there", so a refusal would leave them with no
/// display at all. Inside a namespace of its own that socket is not there, and they use the one by path.
fn scopes(plan: &Plan) -> landlock::BitFlags<Scope> {
    let open_abstract = plan.unix && !plan.netns && plan.forward.is_none();
    if open_abstract { Scope::Signal.into() } else { Scope::from_all(SCOPE_ABI) }
}

fn restrict_with_landlock(plan: &Plan, support: &Support) -> Result<(), String> {
    let handles_net = !matches!(plan.net, Net::Open) && support.landlock >= NET_ABI as u8;
    let mut ruleset =
        Ruleset::default().handle_access(AccessFs::from_all(FS_ABI)).map_err(|e| format!("landlock: {e}"))?;
    if handles_net {
        ruleset = ruleset.handle_access(AccessNet::from_all(NET_ABI)).map_err(|e| format!("landlock: {e}"))?;
    }
    if support.landlock >= SCOPE_ABI as u8 {
        ruleset = ruleset.scope(scopes(plan)).map_err(|e| format!("landlock: {e}"))?;
    }
    let mut ruleset = ruleset.create().map_err(|e| format!("landlock: {e}"))?;

    // `AccessFs::from_read` includes `Execute`: reading the system's files must not mean starting its programs.
    let read = AccessFs::ReadFile | AccessFs::ReadDir;
    let write = AccessFs::from_write(FS_ABI) | read;
    let run = read | AccessFs::Execute;
    // Most specific last does not matter: rights only add up. A path that is not
    // there is skipped: nothing can be read from it anyway.
    for (paths, access) in [(&plan.read, read), (&plan.write, write), (&plan.exec, run)] {
        for path in paths {
            let Ok(fd) = PathFd::new(path) else {
                // Rules are made at start: a folder created later is not covered.
                if !plan.optional.contains(path) {
                    eprintln!("graphrt sandbox: {} does not exist, so it is not granted", path.display());
                }
                continue;
            };
            ruleset = ruleset.add_rule(PathBeneath::new(fd, access)).map_err(|e| format!("landlock: {path:?}: {e}"))?;
        }
    }
    // The display server's socket: connecting to it by path is a right from Landlock 9, and a kernel without it
    // leaves the right out (the rule is best effort), which is why `plan.unix` opens seccomp's door for it.
    for path in &plan.connect {
        let Ok(fd) = PathFd::new(path) else {
            eprintln!("graphrt sandbox: the display socket {} does not exist, so it is not granted", path.display());
            continue;
        };
        ruleset = ruleset
            .add_rule(PathBeneath::new(fd, AccessFs::ResolveUnix))
            .map_err(|e| format!("landlock: {path:?}: {e}"))?;
    }
    if let (true, Net::Proxy { port }) = (handles_net, &plan.net) {
        ruleset = ruleset
            .add_rule(NetPort::new(*port, AccessNet::ConnectTcp))
            .map_err(|e| format!("landlock: proxy port: {e}"))?;
    }
    let status = ruleset.restrict_self().map_err(|e| format!("landlock: {e}"))?;
    match status.ruleset {
        RulesetStatus::NotEnforced => Err("landlock: the kernel did not enforce the rules".to_owned()),
        // Partly enforced only where a newer ABI than needed was asked for (the scopes).
        RulesetStatus::FullyEnforced | RulesetStatus::PartiallyEnforced => Ok(()),
    }
}

/// Every socket type number besides streams (1), as `socket(2)` takes it (the low nibble).
const NON_STREAM_TYPES: [i32; 15] = [0, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

/// Calls a plugin never needs and that would let it reach other processes, new
/// namespaces, the network around the socket rules, or the kernel.
const DENIED_CALLS: &[i64] = &[
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_pidfd_getfd,
    libc::SYS_kcmp,
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_pivot_root,
    libc::SYS_chroot,
    libc::SYS_unshare,
    libc::SYS_setns,
    libc::SYS_kexec_load,
    libc::SYS_init_module,
    libc::SYS_finit_module,
    libc::SYS_delete_module,
    libc::SYS_bpf,
    libc::SYS_perf_event_open,
    libc::SYS_keyctl,
    libc::SYS_add_key,
    libc::SYS_request_key,
    libc::SYS_userfaultfd,
    libc::SYS_open_by_handle_at,
    libc::SYS_reboot,
    libc::SYS_swapon,
    libc::SYS_swapoff,
    // `IORING_OP_SOCKET` makes sockets without the `socket` call that the rules below look at.
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
];

/// Before Landlock 3 `truncate(2)` is not a right, so any file the user can write could be emptied.
const TRUNCATE_CALLS: &[i64] = &[libc::SYS_truncate, libc::SYS_ftruncate];

fn install_seccomp(net: &Net, landlock: u8, unix: bool) -> Result<(), String> {
    let program = seccomp_program(net, landlock, unix)?;
    seccompiler::apply_filter(&program).map_err(|e| format!("seccomp: {e}"))
}

/// The syscall filter for `net` on a kernel with Landlock `landlock`. `unix`: Unix sockets are allowed whatever the
/// kernel can pin them to (a plugin with `permissions.display`).
fn seccomp_program(net: &Net, landlock: u8, unix: bool) -> Result<BpfProgram, String> {
    let mut rules: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();
    let truncate = if landlock < ABI::V3 as u8 { TRUNCATE_CALLS } else { &[] };
    for call in DENIED_CALLS.iter().chain(truncate) {
        // An empty list matches the call whatever its arguments.
        rules.insert(*call, Vec::new());
    }
    let unix_by_path_open = landlock >= UNIX_ABI as u8 || unix;
    let mut sockets = Vec::new();
    match net {
        // The network is open on purpose. Unix sockets by path still need the right kernel.
        Net::Open => {
            if !unix_by_path_open {
                sockets.push(socket_rule(&[(0, Cmp::Eq(libc::AF_UNIX))])?);
            }
        }
        _ => {
            // Only these families exist for the plugin: Unix sockets when Landlock 9 pins them to
            // folders, and the Internet's two when there is a proxy. Packet, netlink, vsock and
            // the rest never.
            let mut allowed = Vec::new();
            if unix_by_path_open {
                allowed.push(libc::AF_UNIX);
            }
            if matches!(net, Net::Proxy { .. }) {
                allowed.extend([libc::AF_INET, libc::AF_INET6]);
            }
            if allowed.is_empty() {
                // Not a socket of any family: an empty list of rules matches the call whatever it asks for.
                rules.insert(libc::SYS_socket, Vec::new());
            } else {
                sockets.push(socket_rule(&allowed.iter().map(|family| (0, Cmp::Ne(*family))).collect::<Vec<_>>())?);
            }
            if matches!(net, Net::Proxy { .. }) {
                for family in [libc::AF_INET, libc::AF_INET6] {
                    // TCP only: not datagrams, raw packets, SCTP, or MPTCP, which Landlock does not
                    // count as TCP and would pass its port rule to anywhere.
                    sockets.push(socket_rule(&[
                        (0, Cmp::Eq(family)),
                        (2, Cmp::Ne(0)),
                        (2, Cmp::Ne(libc::IPPROTO_TCP)),
                    ])?);
                    for kind in NON_STREAM_TYPES {
                        sockets.push(socket_rule(&[(0, Cmp::Eq(family)), (1, Cmp::TypeIs(kind))])?);
                    }
                }
            }
        }
    }
    if !sockets.is_empty() {
        rules.insert(libc::SYS_socket, sockets);
    }
    let arch = seccompiler::TargetArch::try_from(std::env::consts::ARCH).map_err(|e| format!("seccomp: {e}"))?;
    let filter = SeccompFilter::new(rules, SeccompAction::Allow, SeccompAction::Errno(libc::EPERM as u32), arch)
        .map_err(|e| format!("seccomp: {e}"))?;
    filter.try_into().map_err(|e| format!("seccomp: {e}"))
}

/// A comparison of one argument of `socket(family, type, protocol)`.
enum Cmp {
    Eq(i32),
    Ne(i32),
    /// The type, without the flags (`SOCK_NONBLOCK`, `SOCK_CLOEXEC`) in the high bits.
    TypeIs(i32),
}

/// A rule matching `socket` calls whose arguments all satisfy `tests` (argument index, comparison).
fn socket_rule(tests: &[(u8, Cmp)]) -> Result<SeccompRule, String> {
    let bad = |e: seccompiler::BackendError| format!("seccomp: {e}");
    let mut conditions = Vec::with_capacity(tests.len());
    for (index, test) in tests {
        let (op, value) = match test {
            Cmp::Eq(value) => (SeccompCmpOp::Eq, *value),
            Cmp::Ne(value) => (SeccompCmpOp::Ne, *value),
            Cmp::TypeIs(value) => (SeccompCmpOp::MaskedEq(0xf), *value),
        };
        conditions.push(SeccompCondition::new(*index, SeccompCmpArgLen::Dword, op, value as u64).map_err(bad)?);
    }
    SeccompRule::new(conditions).map_err(bad)
}

#[cfg(test)]
mod tests {
    use super::super::plan::Forward;
    use super::*;

    fn plan(forward: bool) -> Plan {
        Plan {
            read: vec![],
            write: vec![],
            exec: vec![],
            net: Net::Proxy { port: 3128 },
            forward: forward.then(|| Forward { socket: "/tmp/x/p.sock".into() }),
            connect: vec![],
            unix: false,
            netns: false,
            optional: vec![],
        }
    }

    #[test]
    fn abstract_sockets_stay_scoped_unless_a_display_outside_a_namespace_needs_them() {
        let all = Scope::from_all(SCOPE_ABI);
        let mut plan = plan(false);
        assert_eq!(scopes(&plan), all);
        plan.unix = true;
        assert_eq!(
            scopes(&plan),
            landlock::BitFlags::from(Scope::Signal),
            "libxcb tries the abstract socket first and gives up on EPERM"
        );
        plan.netns = true;
        assert_eq!(scopes(&plan), all, "inside a network namespace the host's abstract sockets are not there");
        plan.netns = false;
        plan.forward = Some(Forward { socket: "/tmp/x/p.sock".into() });
        assert_eq!(scopes(&plan), all);
    }

    #[test]
    fn seccomp_programs_build_for_every_way_a_plugin_may_use_unix_sockets() {
        for (net, landlock, unix) in [
            (Net::Closed, 6, false),
            (Net::Closed, 6, true),
            (Net::Closed, 9, false),
            (Net::Open, 6, true),
            (Net::Proxy { port: 3128 }, 6, true),
        ] {
            assert!(seccomp_program(&net, landlock, unix).is_ok(), "{net:?} {landlock} {unix}");
        }
    }

    #[test]
    fn a_plugin_in_a_namespace_does_not_need_landlock_port_rules_and_one_without_does() {
        // Linux 5.13 to 6.6: Landlock has files and no TCP rules (versions 1 to 3).
        let old = Support { landlock: 1, seccomp: true };
        assert!(check_support(&plan(true), &old).is_ok(), "the namespace is the boundary");
        let error = check_support(&plan(false), &old).unwrap_err();
        assert!(error.contains("Landlock 4"), "{error}");
        // No Landlock at all is a no in both.
        let none = Support { landlock: 0, seccomp: true };
        assert!(check_support(&plan(true), &none).is_err());
    }

    /// A listener on an abstract Unix socket, named by the process and a counter, that accepts and drops connections.
    fn abstract_listener(tag: &str) -> (std::os::unix::net::UnixListener, String) {
        use std::os::linux::net::SocketAddrExt;
        let name = format!("graphrt-test-{tag}-{}", std::process::id());
        let address = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes()).expect("address");
        let listener = std::os::unix::net::UnixListener::bind_addr(&address).expect("bind");
        (listener, name)
    }

    /// The child half of [`landlock_scope_closes_the_hosts_abstract_sockets_only_with_a_namespace`]: confines this
    /// thread as the plan says, then tries the abstract socket and checks the outcome. It does nothing in a normal
    /// test run (no `GRAPHRT_TEST_SCOPE_CHILD`).
    #[test]
    fn scope_child() {
        use std::os::linux::net::SocketAddrExt;
        let Ok(expect) = std::env::var("GRAPHRT_TEST_SCOPE_CHILD") else { return };
        let name = std::env::var("GRAPHRT_TEST_SCOPE_NAME").expect("socket name");
        let mut plan = plan(false);
        plan.net = Net::Open;
        plan.forward = None;
        plan.unix = true;
        plan.netns = expect == "closed";
        apply(&plan).expect("apply");
        let address = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes()).expect("address");
        let result = std::os::unix::net::UnixStream::connect_addr(&address);
        match expect.as_str() {
            "open" => assert!(result.is_ok(), "a display outside a namespace needs the abstract socket: {result:?}"),
            _ => assert!(
                matches!(&result, Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied),
                "the host's abstract socket was reachable inside a namespace: {result:?}"
            ),
        }
    }

    /// The scope on abstract sockets, enforced by the kernel: a plugin that is in a network namespace (or has the
    /// forwarder's) cannot connect to the host's abstract socket, and one with `display` outside it can. Each case runs in
    /// a child process, since confinement cannot be undone.
    #[test]
    fn landlock_scope_closes_the_hosts_abstract_sockets_only_with_a_namespace() {
        let support = Support::detect();
        if support.landlock < SCOPE_ABI as u8 || !support.seccomp {
            assert!(std::env::var_os("GRAPHRT_REQUIRE_LANDLOCK_SCOPE").is_none(), "this kernel has no Landlock scopes");
            eprintln!("skipping: Landlock {} has no scopes (needs {})", support.landlock, SCOPE_ABI as u8);
            return;
        }
        let (listener, name) = abstract_listener("scope");
        std::thread::spawn(move || for _connection in listener.incoming() {});
        let exe = std::env::current_exe().expect("test binary");
        for expect in ["open", "closed"] {
            let output = std::process::Command::new(&exe)
                .args(["--exact", "plugin_sandbox::linux::tests::scope_child", "--nocapture", "--test-threads=1"])
                .env("GRAPHRT_TEST_SCOPE_CHILD", expect)
                .env("GRAPHRT_TEST_SCOPE_NAME", &name)
                .output()
                .expect("child");
            assert!(
                output.status.success(),
                "{expect}: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}
