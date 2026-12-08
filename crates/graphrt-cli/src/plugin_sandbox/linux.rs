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

use super::plan::{Net, Plan};

/// File rules need Landlock 1 (Linux 5.13). The newest rights this crate version knows
/// are asked for too, best effort: a kernel that has them (connecting to Unix sockets by
/// path, ioctls on devices) restricts them, an older one does not.
const FS_ABI: ABI = ABI::V9;
/// Rules on TCP ports need Landlock 4 (Linux 6.7).
const NET_ABI: ABI = ABI::V4;
/// Scopes (no signals or abstract sockets outside the sandbox) need Landlock 6 (Linux 6.12).
const SCOPE_ABI: ABI = ABI::V6;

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
        let landlock = if supported(&|r| r.scope(Scope::from_all(SCOPE_ABI))) {
            SCOPE_ABI as u8
        } else if supported(&|r| r.handle_access(AccessNet::from_all(NET_ABI))) {
            NET_ABI as u8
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
    match plan.net {
        Net::Proxy { .. } => support.proxy()?,
        _ => support.files()?,
    }
    restrict_with_landlock(plan, &support)?;
    install_seccomp(&plan.net)
}

fn restrict_with_landlock(plan: &Plan, support: &Support) -> Result<(), String> {
    let handles_net = !matches!(plan.net, Net::Open) && support.landlock >= NET_ABI as u8;
    let mut ruleset =
        Ruleset::default().handle_access(AccessFs::from_all(FS_ABI)).map_err(|e| format!("landlock: {e}"))?;
    if handles_net {
        ruleset = ruleset.handle_access(AccessNet::from_all(NET_ABI)).map_err(|e| format!("landlock: {e}"))?;
    }
    if support.landlock >= SCOPE_ABI as u8 {
        ruleset = ruleset.scope(Scope::from_all(SCOPE_ABI)).map_err(|e| format!("landlock: {e}"))?;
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
            let Ok(fd) = PathFd::new(path) else { continue };
            ruleset = ruleset.add_rule(PathBeneath::new(fd, access)).map_err(|e| format!("landlock: {path:?}: {e}"))?;
        }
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

/// Socket families that reach the network or the machine's other interfaces.
const NET_FAMILIES: [i32; 2] = [libc::AF_INET, libc::AF_INET6];
/// Families no plugin has a reason for.
const OTHER_FAMILIES: [i32; 4] = [libc::AF_PACKET, libc::AF_VSOCK, libc::AF_BLUETOOTH, libc::AF_NETLINK];
/// Socket types besides streams: datagrams and raw packets get around a TCP proxy.
const NON_STREAM_TYPES: [i32; 4] = [libc::SOCK_DGRAM, libc::SOCK_RAW, libc::SOCK_RDM, libc::SOCK_SEQPACKET];

/// Calls a plugin never needs and that would let it reach other processes or the kernel.
const DENIED_CALLS: &[i64] = &[
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_pivot_root,
    libc::SYS_chroot,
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
];

fn install_seccomp(net: &Net) -> Result<(), String> {
    let program = seccomp_program(net)?;
    seccompiler::apply_filter(&program).map_err(|e| format!("seccomp: {e}"))
}

/// The syscall filter for `net`.
fn seccomp_program(net: &Net) -> Result<BpfProgram, String> {
    let mut rules: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();
    for call in DENIED_CALLS {
        // An empty list matches the call whatever its arguments.
        rules.insert(*call, Vec::new());
    }
    let mut sockets = Vec::new();
    if !matches!(net, Net::Open) {
        for family in OTHER_FAMILIES {
            sockets.push(socket_rule(family, None)?);
        }
        for family in NET_FAMILIES {
            match net {
                // No Internet at all.
                Net::Closed => sockets.push(socket_rule(family, None)?),
                // Streams only (to the proxy, which Landlock pins down): no datagrams to anywhere.
                _ => {
                    for kind in NON_STREAM_TYPES {
                        sockets.push(socket_rule(family, Some(kind))?);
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

/// A rule matching `socket(family, kind, ...)`: any type when `kind` is `None`.
fn socket_rule(family: i32, kind: Option<i32>) -> Result<SeccompRule, String> {
    let bad = |e: seccompiler::BackendError| format!("seccomp: {e}");
    let mut conditions =
        vec![SeccompCondition::new(0, SeccompCmpArgLen::Dword, SeccompCmpOp::Eq, family as u64).map_err(bad)?];
    if let Some(kind) = kind {
        // The low nibble is the type, the rest are flags (`SOCK_NONBLOCK`, `SOCK_CLOEXEC`).
        conditions.push(
            SeccompCondition::new(1, SeccompCmpArgLen::Dword, SeccompCmpOp::MaskedEq(0xf), kind as u64).map_err(bad)?,
        );
    }
    SeccompRule::new(conditions).map_err(bad)
}
