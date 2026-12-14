//! What a sandboxed plugin process may use: the plan the host works out from
//! the manifest and the helper applies to itself before it runs the plugin.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use graphrt_plugin::{ExecPermission, SandboxRequest};
use serde::{Deserialize, Serialize};

/// Read access every sandboxed plugin gets: libraries, interpreters' standard
/// libraries, certificates, name resolution, the process's own `/proc` entry.
/// The home directory and other users' data are not here.
const SYSTEM_READ: &[&str] = &[
    "/usr",
    "/lib",
    "/lib32",
    "/lib64",
    "/bin",
    "/sbin",
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/ssl",
    "/etc/ca-certificates",
    "/etc/pki",
    "/etc/resolv.conf",
    "/etc/hosts",
    "/etc/nsswitch.conf",
    "/etc/host.conf",
    "/etc/gai.conf",
    "/etc/passwd",
    "/etc/group",
    "/etc/localtime",
    "/etc/timezone",
    "/etc/os-release",
    "/etc/mime.types",
    "/etc/alternatives",
    "/proc/self",
    "/proc/thread-self",
    "/proc/cpuinfo",
    "/proc/meminfo",
    "/proc/sys/kernel/random",
    "/sys/devices/system/cpu",
    "/dev/urandom",
    "/dev/random",
    "/dev/zero",
];

/// Devices a plugin may write.
const SYSTEM_WRITE: &[&str] = &["/dev/null"];

/// Where programs live, for `exec: true`.
const SYSTEM_EXEC: &[&str] = &["/usr", "/bin", "/sbin"];

/// How the plugin may use the network.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Net {
    /// Not restricted (`permissions.network: true` and no `domains`).
    Open,
    /// No TCP or UDP (nothing declared).
    Closed,
    /// TCP to one local proxy that only lets the declared domains through.
    Proxy {
        /// The port the proxy listens on at 127.0.0.1.
        port: u16,
    },
}

/// The confinement of one plugin process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Files and folders the process may read.
    pub read: Vec<PathBuf>,
    /// Files and folders the process may read and change.
    pub write: Vec<PathBuf>,
    /// Files and folders of programs the process may start.
    pub exec: Vec<PathBuf>,
    /// The network.
    pub net: Net,
    /// The plugin is in a network namespace of its own (`bwrap --unshare-net`), where nothing reaches the host:
    /// the helper starts a forwarder first that carries `Net::Proxy`'s port to the host's proxy through this socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward: Option<Forward>,
    /// Unix sockets the process may connect to (the display server), where the kernel can pin sockets to paths.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connect: Vec<PathBuf>,
    /// The process may create Unix sockets whatever the kernel can pin (`permissions.display`). On a kernel whose
    /// Landlock cannot say which sockets by path (before version 9) this lets it reach any it can open.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unix: bool,
    /// The process is in a network namespace of its own (bubblewrap's `--unshare-net`), so the host's abstract Unix
    /// sockets are not there to reach. Without it, `permissions.display` has to leave abstract sockets open (below).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub netns: bool,
    /// Paths of the lists above that need not exist (the system's own: not every system has `/lib32`),
    /// so that only a missing path the manifest asked for is reported.
    #[serde(default)]
    pub optional: Vec<PathBuf>,
}

/// The way out of a network namespace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forward {
    /// The Unix socket of the host's proxy.
    pub socket: PathBuf,
}

/// How the network of this plugin is confined, before the proxy has a port.
pub fn wanted_net(permissions: &graphrt_plugin::Permissions) -> Net {
    if !permissions.domains.is_empty() {
        Net::Proxy { port: 0 }
    } else if permissions.network {
        Net::Open
    } else {
        Net::Closed
    }
}

/// Work out the plan for `request`. `scratch` is the plugin's private writable
/// directory, `net` its network (with the proxy's port) and `path` the `PATH`
/// programs are looked up in.
///
/// @throws String - A program the plugin needs cannot be found.
pub fn build(
    request: &SandboxRequest<'_>,
    scratch: &Path,
    net: Net,
    path: Option<&OsStr>,
    host_env: &dyn Fn(&str) -> Option<String>,
) -> Result<Plan, String> {
    let permissions = request.permissions;
    let mut read: Vec<PathBuf> = SYSTEM_READ.iter().map(PathBuf::from).collect();
    let mut write: Vec<PathBuf> = SYSTEM_WRITE.iter().map(PathBuf::from).collect();
    let mut exec = Vec::new();

    // `--plugins ./plugins` gives relative paths, and a rule must name the real folder: the helper runs in the plugin's.
    let dir = absolute(request.dir);
    read.push(dir.clone());
    read.push(absolute(request.cwd));
    write.push(scratch.to_path_buf());
    if let Some(files) = &request.files_dir {
        if request.files_write {
            write.push(files.clone());
        } else {
            read.push(files.clone());
        }
    }
    if let Some(fs) = &permissions.fs {
        for path in &fs.read {
            read.extend(resolve(path, &dir, host_env)?);
        }
        for path in &fs.write {
            write.extend(resolve(path, &dir, host_env)?);
        }
    }

    // The plugin's own program, and what it needs to start: its shebang
    // interpreter and the folder of the installation (`<prefix>/bin/python3`).
    let program = locate(request.program, path)
        .ok_or_else(|| format!("cannot find the program `{}` on PATH", request.program.display()))?;
    add_program(&program, path, &mut read, &mut exec, 0)?;

    match &permissions.exec {
        Some(ExecPermission::Any(true)) => exec.extend(SYSTEM_EXEC.iter().map(PathBuf::from)),
        Some(ExecPermission::Programs(names)) => {
            for name in names {
                for found in exec_targets(name, &dir, path, host_env)? {
                    add_program(&found, path, &mut read, &mut exec, 0)?;
                }
            }
        }
        Some(ExecPermission::Any(false)) | None => {}
    }
    let (mut connect, mut unix) = (Vec::new(), false);
    if permissions.display {
        let display = super::display::resolve(host_env, &|path| path.exists());
        read.extend(display.read);
        connect = display.sockets;
        unix = true;
    }
    let optional = SYSTEM_READ.iter().chain(SYSTEM_WRITE).chain(SYSTEM_EXEC).map(PathBuf::from).collect();
    Ok(Plan {
        read: unique(read),
        write: unique(write),
        exec: unique(exec),
        net,
        forward: None,
        connect,
        unix,
        netns: false,
        optional,
    })
}

/// The most files or folders one `*` entry of `permissions.exec` may match.
const MAX_GLOB_MATCHES: usize = 32;

/// What an entry of `permissions.exec` grants: a program name is looked up on `PATH`, an absolute path is that file,
/// and an entry with a folder variable (`${NAME}/sub`) or a relative path (inside the plugin folder, as `fs` has it)
/// is the folder the person set, or the plugin's own, where a `*` stands for part of one folder name. A folder is
/// granted whole (what is under it can be started). A variable that is not set grants nothing, and a pattern
/// that matches nothing grants nothing and says so, so a browser that is not installed does not stop the plugin.
///
/// @throws String - A program that is not on `PATH` or not there, or a folder variable that names a wide folder.
fn exec_targets(
    entry: &str,
    dir: &Path,
    path: Option<&OsStr>,
    host_env: &dyn Fn(&str) -> Option<String>,
) -> Result<Vec<PathBuf>, String> {
    let folder_entry = graphrt_plugin::fs_path_variable(entry).ok().flatten().is_some()
        || (!Path::new(entry).is_absolute() && entry.contains('/'));
    if !folder_entry {
        let found = locate(Path::new(entry), path)
            .ok_or_else(|| format!("`permissions.exec` lists `{entry}`, which is not on PATH"))?;
        return Ok(vec![found]);
    }
    let Some(base) = resolve(entry, dir, host_env)? else { return Ok(Vec::new()) };
    let root = if entry.contains('*') { Some(glob_root(entry, &base, dir, host_env)?) } else { None };
    let candidates = expand_glob(&base);
    let mut found = Vec::new();
    for candidate in candidates {
        match std::fs::canonicalize(&candidate) {
            Ok(real) => {
                // A star must not lead out of the folder it is in, through a symlink the folder holds.
                if let Some(root) = &root
                    && !real.starts_with(root)
                {
                    return Err(format!(
                        "`permissions.exec` entry `{entry}` matches `{}`, which leads to `{}`, outside `{}`",
                        candidate.display(),
                        real.display(),
                        root.display()
                    ));
                }
                found.push(real);
            }
            Err(_) => {
                eprintln!("graphrt sandbox: `permissions.exec` entry `{entry}`: {} does not exist", candidate.display())
            }
        }
    }
    if found.is_empty() {
        eprintln!("graphrt sandbox: `permissions.exec` entry `{entry}` matches nothing, so it is not granted");
    }
    Ok(found)
}

/// The real folder a `*` entry must stay inside, after checking where it starts. The part before the first `*` is
/// the base: for a folder variable it must not be the root, the person's home or a folder above it (`${VAR}/*` with
/// `VAR=/` would grant everything under `/`), and for a path in the plugin folder it must be inside that folder
/// (a symlink there would lead out of it, as `resolve` refuses for an entry without a `*`).
///
/// @throws String - The base is wide, or is a symlink out of the plugin folder.
fn glob_root(
    entry: &str,
    base: &Path,
    dir: &Path,
    host_env: &dyn Fn(&str) -> Option<String>,
) -> Result<PathBuf, String> {
    let fixed: PathBuf =
        base.components().take_while(|component| !component.as_os_str().to_string_lossy().contains('*')).collect();
    let variable = graphrt_plugin::fs_path_variable(entry).ok().flatten();
    if let Some(name) = variable {
        if let Some(value) = host_env(name) {
            refuse_wide_folder(name, Path::new(&value), host_env)?;
        }
        refuse_wide_folder(name, &fixed, host_env)?;
    }
    let real = std::fs::canonicalize(&fixed).unwrap_or_else(|_| fixed.clone());
    if variable.is_none() {
        let home = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        if !real.starts_with(&home) {
            return Err(format!(
                "`permissions.exec` entry `{entry}` starts at `{}`, which leads to `{}`, outside the plugin's folder",
                fixed.display(),
                real.display()
            ));
        }
        return Ok(home);
    }
    // A symlink between the variable's folder and the `*` must not lead out of it. The folder itself may be a symlink:
    // that is the operator's choice.
    let name = variable.unwrap_or_default();
    let value = host_env(name).map(PathBuf::from).unwrap_or_default();
    let value_real = std::fs::canonicalize(&value).unwrap_or(value);
    if !real.starts_with(&value_real) {
        return Err(format!(
            "`permissions.exec` entry `{entry}` starts at `{}`, which leads to `{}`, outside `${{{name}}}` (`{}`)",
            fixed.display(),
            real.display(),
            value_real.display()
        ));
    }
    refuse_wide_folder(name, &real, host_env)?;
    Ok(real)
}

/// `path` with each `*` of a segment expanded to the entries of its folder that match, at most [`MAX_GLOB_MATCHES`],
/// sorted. A path without `*` is returned as it is.
fn expand_glob(path: &Path) -> Vec<PathBuf> {
    let mut current = vec![PathBuf::new()];
    for component in path.components() {
        let segment = component.as_os_str().to_string_lossy().into_owned();
        let mut next = Vec::new();
        if !segment.contains('*') || matches!(component, std::path::Component::RootDir) {
            next.extend(current.iter().map(|base| base.join(component.as_os_str())));
        } else {
            for base in &current {
                let Ok(entries) = std::fs::read_dir(base) else { continue };
                let mut names: Vec<String> = entries
                    .flatten()
                    .filter_map(|entry| entry.file_name().into_string().ok())
                    .filter(|name| wildcard_matches(&segment, name))
                    .collect();
                names.sort();
                next.extend(names.into_iter().map(|name| base.join(name)));
            }
        }
        next.truncate(MAX_GLOB_MATCHES);
        current = next;
    }
    current
}

/// Whether `name` matches `pattern`, where `*` stands for any run of characters (none too) and nothing else is special.
fn wildcard_matches(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let Some(first) = parts.next() else { return false };
    let Some(mut rest) = name.strip_prefix(first) else { return false };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else { return rest.is_empty() };
    for part in middle {
        let Some(at) = rest.find(part) else { return false };
        rest = rest.get(at + part.len()..).unwrap_or_default();
    }
    rest.ends_with(last)
}

/// `path` as an absolute path: the real folder when it exists, else the working directory joined to it.
fn absolute(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).or_else(|_| std::path::absolute(path)).unwrap_or_else(|_| path.to_path_buf())
}

/// A path of `permissions.fs`: absolute, inside the plugin directory, or `${NAME}` (with an optional `/sub`): the
/// folder the host's variable `NAME` names, which the manifest lists in `permissions.env`. A variable that is not set,
/// or is not an absolute path, grants nothing: the plugin was not told a folder either.
///
/// @throws String - The variable names the root, or the person's home or a folder that holds it: a folder variable
///   is for a folder of the plugin, not for everything the person owns.
fn resolve(path: &str, dir: &Path, host_env: &dyn Fn(&str) -> Option<String>) -> Result<Option<PathBuf>, String> {
    if let Ok(Some(name)) = graphrt_plugin::fs_path_variable(path) {
        let Some(value) = host_env(name).filter(|value| Path::new(value).is_absolute()) else { return Ok(None) };
        let rest = path.strip_prefix("${").and_then(|p| p.split_once('}')).map_or("", |(_, after)| after);
        let base = PathBuf::from(&value);
        let folder = if rest.is_empty() { base } else { base.join(rest.trim_start_matches('/')) };
        refuse_wide_folder(name, &folder, host_env)?;
        return Ok(Some(folder));
    }
    let path = Path::new(path);
    if path.is_absolute() {
        return Ok(Some(path.to_path_buf()));
    }
    // A relative entry is inside the plugin's folder. A symlink in that folder must not lead out of it: the rule would
    // follow it, and the entry that reads `data` would grant what `data` points to.
    let inside = dir.join(path);
    if let (Ok(real), Ok(home)) = (std::fs::canonicalize(&inside), std::fs::canonicalize(dir))
        && !real.starts_with(&home)
    {
        return Err(format!(
            "`permissions.fs` entry `{}` is a symlink that leads to `{}`, outside the plugin's folder",
            path.display(),
            real.display()
        ));
    }
    Ok(Some(inside))
}

/// Refuse the root, the person's home and the folders above it, as the value of a folder variable.
fn refuse_wide_folder(name: &str, folder: &Path, host_env: &dyn Fn(&str) -> Option<String>) -> Result<(), String> {
    let real = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let mut homes: Vec<PathBuf> =
        ["HOME", "USERPROFILE"].iter().filter_map(|v| host_env(v)).map(PathBuf::from).collect();
    homes.extend(homes.clone().iter().filter_map(|home| std::fs::canonicalize(home).ok()));
    let wide = |candidate: &Path| candidate.parent().is_none() || homes.iter().any(|home| home.starts_with(candidate));
    if wide(folder) || wide(&real) {
        return Err(format!(
            "`${{{name}}}` is `{}`, which is the root, your home or a folder above it: a folder variable must name a \
             folder made for the plugin (a subfolder of your home is fine)",
            folder.display()
        ));
    }
    Ok(())
}

/// The file `program` names: itself when it has a directory part, else the
/// first match on `path`. Symlinks are followed: a rule must name the real file.
fn locate(program: &Path, path: Option<&OsStr>) -> Option<PathBuf> {
    if program.components().count() > 1 {
        return std::fs::canonicalize(program).ok();
    }
    let path = path?;
    std::env::split_paths(path).map(|dir| dir.join(program)).find_map(|candidate| {
        let real = std::fs::canonicalize(&candidate).ok()?;
        real.is_file().then_some(real)
    })
}

/// Allow starting `program`, and read what it needs to run.
fn add_program(
    program: &Path,
    path: Option<&OsStr>,
    read: &mut Vec<PathBuf>,
    exec: &mut Vec<PathBuf>,
    depth: usize,
) -> Result<(), String> {
    exec.push(program.to_path_buf());
    // The kernel opens the dynamic loader of a binary to execute it, so it needs the right too.
    exec.extend(elf_interpreter(program).and_then(|loader| std::fs::canonicalize(loader).ok()));
    // `<prefix>/bin/<program>`: the prefix holds the standard library of an interpreter.
    if let Some(bin) = program.parent()
        && bin.file_name() == Some(OsStr::new("bin"))
        && let Some(prefix) = bin.parent()
        && prefix != Path::new("/")
    {
        read.push(prefix.to_path_buf());
    }
    if depth >= 3 {
        return Ok(());
    }
    // A script starts its interpreter (`#!/usr/bin/env python3`).
    let Some(words) = shebang(program) else { return Ok(()) };
    let mut words = words.into_iter();
    let Some(first) = words.next() else { return Ok(()) };
    let via_env = Path::new(&first).file_name() == Some(OsStr::new("env"));
    let interpreter =
        if via_env { words.find(|word| !word.starts_with('-')).unwrap_or_default() } else { first.clone() };
    if interpreter.is_empty() {
        return Ok(());
    }
    let found = locate(Path::new(&interpreter), path)
        .ok_or_else(|| format!("`{}` starts with `#!{interpreter}`, which cannot be found", program.display()))?;
    if via_env && let Some(env) = locate(Path::new(&first), path) {
        exec.push(env);
    }
    add_program(&found, path, read, exec, depth + 1)
}

/// The dynamic loader (`PT_INTERP`) of a 64 bit little endian ELF binary, if it has one.
fn elf_interpreter(program: &Path) -> Option<PathBuf> {
    use std::io::{Read, Seek, SeekFrom};
    const PT_INTERP: u32 = 3;
    let mut file = std::fs::File::open(program).ok()?;
    let mut header = [0u8; 64];
    file.read_exact(&mut header).ok()?;
    // Magic, 64 bit, little endian.
    if header.get(..6)? != [0x7f, b'E', b'L', b'F', 2, 1] {
        return None;
    }
    let number = |at: usize, len: usize| -> Option<u64> {
        let bytes = header.get(at..at + len)?;
        Some(bytes.iter().rev().fold(0u64, |acc, byte| (acc << 8) | u64::from(*byte)))
    };
    let table = number(0x20, 8)?;
    let entry_size = number(0x36, 2)?;
    let entries = number(0x38, 2)?;
    for index in 0..entries {
        file.seek(SeekFrom::Start(table.checked_add(index.checked_mul(entry_size)?)?)).ok()?;
        let mut entry = [0u8; 56];
        file.read_exact(&mut entry).ok()?;
        let field = |at: usize, len: usize| -> Option<u64> {
            let bytes = entry.get(at..at + len)?;
            Some(bytes.iter().rev().fold(0u64, |acc, byte| (acc << 8) | u64::from(*byte)))
        };
        if field(0, 4)? == u64::from(PT_INTERP) {
            let (offset, size) = (field(8, 8)?, usize::try_from(field(32, 8)?).ok()?.min(4096));
            file.seek(SeekFrom::Start(offset)).ok()?;
            let mut name = vec![0u8; size];
            file.read_exact(&mut name).ok()?;
            let end = name.iter().position(|b| *b == 0).unwrap_or(name.len());
            return Some(PathBuf::from(String::from_utf8_lossy(name.get(..end)?).into_owned()));
        }
    }
    None
}

/// The words after `#!` on the first line of `program`, if it is a script.
fn shebang(program: &Path) -> Option<Vec<String>> {
    use std::io::Read;
    let mut head = [0u8; 256];
    let read = std::fs::File::open(program).ok()?.read(&mut head).ok()?;
    let head = head.get(..read)?;
    let line = head.strip_prefix(b"#!")?.split(|b| *b == b'\n').next()?;
    Some(String::from_utf8_lossy(line).split_whitespace().map(str::to_owned).collect())
}

/// `paths` without repeats, in order.
fn unique(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    paths.into_iter().filter(|path| seen.insert(path.clone())).collect()
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use graphrt_plugin::{FsPermissions, Permissions};

    use super::*;

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::canonicalize(path).unwrap()
    }

    fn request<'a>(dir: &'a Path, program: &'a Path, permissions: &'a Permissions) -> SandboxRequest<'a> {
        SandboxRequest {
            plugin: "p",
            dir,
            cwd: dir,
            program,
            args: &[],
            permissions,
            files_dir: None,
            files_write: false,
        }
    }

    #[test]
    fn nothing_declared_means_no_network_no_programs_and_a_private_scratch() {
        let tmp = tempfile_dir("plan-default");
        let program = script(&tmp, "run.sh", "#!/bin/sh\n");
        let permissions = Permissions { exec: Some(ExecPermission::Any(false)), ..Permissions::default() };
        let plan = build(
            &request(&tmp, &program, &permissions),
            &tmp.join("scratch"),
            wanted_net(&permissions),
            None,
            &no_env,
        )
        .unwrap();
        assert_eq!(plan.net, Net::Closed);
        assert!(plan.read.contains(&tmp));
        assert!(plan.write.contains(&tmp.join("scratch")));
        // Only the plugin's own program and its interpreter may start.
        assert!(plan.exec.contains(&program));
        assert!(plan.exec.iter().any(|p| p.ends_with("sh") || p.ends_with("dash") || p.ends_with("bash")));
        assert!(!plan.exec.iter().any(|p| p == Path::new("/usr")));
        // Nothing of the user's home is readable.
        let home = std::env::var_os("HOME").map(PathBuf::from);
        assert!(plan.read.iter().chain(&plan.write).all(|p| Some(p) != home.as_ref()));
    }

    #[test]
    fn a_relative_plugin_directory_is_granted_as_an_absolute_path() {
        let tmp = tempfile_dir("plan-relative");
        let program = script(&tmp, "run.sh", "#!/bin/sh\n");
        let permissions = Permissions::default();
        let relative = Path::new("no-such-relative-plugin-dir");
        let mut request = request(&tmp, &program, &permissions);
        request.dir = relative;
        request.cwd = relative;
        let plan = build(&request, &tmp.join("s"), Net::Closed, None, &no_env).unwrap();
        let expected = std::env::current_dir().unwrap().join(relative);
        assert!(plan.read.contains(&expected), "{:?}", plan.read);
        assert!(plan.read.iter().all(|p| p.is_absolute()), "{:?}", plan.read);
    }

    #[test]
    fn declared_folders_resolve_against_the_plugin_directory() {
        let tmp = tempfile_dir("plan-fs");
        let program = script(&tmp, "run.sh", "#!/bin/sh\n");
        let permissions = Permissions {
            fs: Some(FsPermissions { read: vec!["/srv/in".into(), "assets".into()], write: vec!["out".into()] }),
            ..Permissions::default()
        };
        let plan = build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, None, &no_env).unwrap();
        assert!(plan.read.contains(&PathBuf::from("/srv/in")));
        assert!(plan.read.contains(&tmp.join("assets")));
        assert!(plan.write.contains(&tmp.join("out")));
    }

    #[test]
    fn exec_lists_resolve_on_path_and_missing_programs_fail() {
        let tmp = tempfile_dir("plan-exec");
        let program = script(&tmp, "run.sh", "#!/bin/sh\n");
        let tool = script(&tmp, "tool", "#!/bin/sh\n");
        let mut permissions =
            Permissions { exec: Some(ExecPermission::Programs(vec!["tool".into()])), ..Permissions::default() };
        let path = std::ffi::OsString::from(format!("{}:/usr/bin:/bin", tmp.display()));
        let plan =
            build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, Some(&path), &no_env).unwrap();
        assert!(plan.exec.contains(&tool));
        permissions.exec = Some(ExecPermission::Programs(vec!["no-such-program-anywhere".into()]));
        let error = build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, Some(&path), &no_env)
            .unwrap_err();
        assert!(error.contains("no-such-program-anywhere"), "{error}");
        permissions.exec = Some(ExecPermission::Any(true));
        let plan =
            build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, Some(&path), &no_env).unwrap();
        assert!(plan.exec.contains(&PathBuf::from("/usr")));
    }

    #[test]
    fn a_binary_names_its_dynamic_loader() {
        // `/bin/sh` is a dynamically linked binary on every Linux this runs on, or a script.
        let sh = std::fs::canonicalize("/bin/sh").unwrap();
        let loader = elf_interpreter(&sh);
        assert!(loader.as_ref().is_none_or(|l| l.to_string_lossy().contains("ld")), "{loader:?}");
        // A script has none, and neither does a missing file.
        let tmp = tempfile_dir("plan-elf");
        let script = script(&tmp, "run.sh", "#!/bin/sh\n");
        assert_eq!(elf_interpreter(&script), None);
        assert_eq!(elf_interpreter(&tmp.join("missing")), None);
    }

    #[test]
    fn the_display_adds_its_socket_its_authority_file_and_the_right_to_make_unix_sockets() {
        let tmp = tempfile_dir("plan-display");
        let program = script(&tmp, "run.sh", "#!/bin/sh\n");
        let authority = tmp.join("Xauthority");
        std::fs::write(&authority, "cookie").unwrap();
        let host = {
            let authority = authority.display().to_string();
            move |name: &str| match name {
                "DISPLAY" => Some(":7".to_owned()),
                "XAUTHORITY" => Some(authority.clone()),
                _ => None,
            }
        };
        let without = Permissions { exec: Some(ExecPermission::Any(false)), ..Permissions::default() };
        let plan = build(&request(&tmp, &program, &without), &tmp.join("scratch"), Net::Closed, None, &host).unwrap();
        assert!(plan.connect.is_empty() && !plan.unix && !plan.read.contains(&authority));

        let with = Permissions { display: true, ..without };
        let plan = build(&request(&tmp, &program, &with), &tmp.join("scratch"), Net::Closed, None, &host).unwrap();
        assert_eq!(plan.connect, [PathBuf::from("/tmp/.X11-unix/X7")]);
        assert!(plan.unix);
        assert!(plan.read.contains(&authority), "{:?}", plan.read);
        assert!(!plan.write.contains(&PathBuf::from("/tmp/.X11-unix")), "a display is not write access to the folder");
        // Not a way to the network: that is still decided by `domains` and `network`.
        assert_eq!(plan.net, Net::Closed);
    }

    #[test]
    fn the_network_follows_domains_then_network() {
        let none = Permissions::default();
        assert_eq!(wanted_net(&none), Net::Closed);
        assert_eq!(wanted_net(&Permissions { network: true, ..none.clone() }), Net::Open);
        let domains = Permissions { network: true, domains: vec!["a.com".into()], ..none };
        assert_eq!(wanted_net(&domains), Net::Proxy { port: 0 });
    }

    #[test]
    fn file_exchange_follows_the_files_permission() {
        let tmp = tempfile_dir("plan-files");
        let program = script(&tmp, "run.sh", "#!/bin/sh\n");
        let permissions = Permissions::default();
        let mut request = request(&tmp, &program, &permissions);
        request.files_dir = Some(PathBuf::from("/tmp/x-files"));
        let plan = build(&request, &tmp.join("s"), Net::Closed, None, &no_env).unwrap();
        assert!(
            plan.read.contains(&PathBuf::from("/tmp/x-files")) && !plan.write.contains(&PathBuf::from("/tmp/x-files"))
        );
        request.files_write = true;
        let plan = build(&request, &tmp.join("s"), Net::Closed, None, &no_env).unwrap();
        assert!(plan.write.contains(&PathBuf::from("/tmp/x-files")));
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn a_folder_named_by_a_variable_is_granted_when_the_host_sets_it_and_not_otherwise() {
        let tmp = tempfile_dir("plan-var");
        let program = script(&tmp, "run.sh", "#!/bin/sh\n");
        let permissions = Permissions {
            env: vec!["GRAPHRT_PLUGIN_P__UPLOAD_DIR".into()],
            fs: Some(FsPermissions {
                read: vec!["${GRAPHRT_PLUGIN_P__UPLOAD_DIR}".into()],
                write: vec!["${GRAPHRT_PLUGIN_P__UPLOAD_DIR}/out".into()],
            }),
            ..Permissions::default()
        };
        let env = |name: &str| (name == "GRAPHRT_PLUGIN_P__UPLOAD_DIR").then(|| "/srv/uploads".to_owned());
        let plan = build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, None, &env).unwrap();
        assert!(plan.read.contains(&PathBuf::from("/srv/uploads")));
        assert!(plan.write.contains(&PathBuf::from("/srv/uploads/out")));
        // Not set: nothing is granted, and the literal text is never taken for a path.
        let plan = build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, None, &no_env).unwrap();
        assert!(
            !plan.read.iter().chain(&plan.write).any(|p| p.to_string_lossy().contains("GRAPHRT_PLUGIN_P__UPLOAD_DIR"))
        );
        // Neither is the root, the home, or a folder above it.
        for wide in ["/", "/home", "/home/someone"] {
            let env = |name: &str| match name {
                "GRAPHRT_PLUGIN_P__UPLOAD_DIR" => Some(wide.to_owned()),
                "HOME" => Some("/home/someone".to_owned()),
                _ => None,
            };
            let error =
                build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, None, &env).unwrap_err();
            assert!(error.contains("your home"), "{wide}: {error}");
        }
        // A subfolder of the home is the normal case, and works.
        let sub = |name: &str| match name {
            "GRAPHRT_PLUGIN_P__UPLOAD_DIR" => Some("/home/someone/uploads".to_owned()),
            "HOME" => Some("/home/someone".to_owned()),
            _ => None,
        };
        let plan = build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, None, &sub).unwrap();
        assert!(plan.read.contains(&PathBuf::from("/home/someone/uploads")));
        // A relative value is not a folder to grant.
        let relative = |_: &str| Some("uploads".to_owned());
        let plan = build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, None, &relative).unwrap();
        assert!(!plan.read.contains(&PathBuf::from("uploads")));
    }

    #[test]
    fn a_star_stands_for_part_of_one_folder_name() {
        assert!(wildcard_matches("chromium-*", "chromium-1255"));
        assert!(wildcard_matches("chromium-*", "chromium-"));
        assert!(wildcard_matches("*", "anything"));
        assert!(wildcard_matches("a*b*c", "aXbYc"));
        assert!(wildcard_matches("a*b*c", "abc"));
        assert!(!wildcard_matches("chromium-*", "chromium_headless-1255"));
        assert!(!wildcard_matches("chromium-*", "xchromium-1"));
        assert!(!wildcard_matches("a*b*c", "acb"));
        assert!(!wildcard_matches("a*b", "ab-extra"));
        // Nothing but `*` is special.
        assert!(!wildcard_matches("c?", "cd"));
        assert!(wildcard_matches("c?", "c?"));
    }

    #[test]
    fn exec_takes_a_folder_variable_a_glob_and_a_plugin_path() {
        let tmp = tempfile_dir("plan-exec-glob");
        let program = script(&tmp, "run.sh", "#!/bin/sh\n");
        let browsers = tmp.join("browsers");
        for name in ["chromium-1255", "chromium-1300", "firefox-9", "chromium_headless_shell-1255"] {
            std::fs::create_dir_all(browsers.join(name).join("chrome-linux")).unwrap();
        }
        let browsers = std::fs::canonicalize(&browsers).unwrap();
        let variable = "GRAPHRT_PLUGIN_P__BROWSERS_DIR";
        let permissions = Permissions {
            env: vec![variable.into()],
            exec: Some(ExecPermission::Programs(vec![format!("${{{variable}}}/chromium-*/chrome-linux")])),
            ..Permissions::default()
        };
        let base = browsers.display().to_string();
        let env = |name: &str| (name == variable).then(|| base.clone());
        let plan = build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, None, &env).unwrap();
        for version in ["chromium-1255", "chromium-1300"] {
            assert!(plan.exec.contains(&browsers.join(version).join("chrome-linux")), "{version}");
        }
        assert!(!plan.exec.iter().any(|p| p.starts_with(browsers.join("firefox-9"))), "not matched by the star");
        assert!(!plan.exec.iter().any(|p| p.starts_with(browsers.join("chromium_headless_shell-1255"))));
        // The variable is not set: nothing is granted, and the plugin still starts.
        let plan = build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, None, &no_env).unwrap();
        assert!(!plan.exec.iter().any(|p| p.starts_with(&browsers)));
        // A pattern that matches nothing grants nothing and does not stop the plugin.
        let empty = |name: &str| (name == variable).then(|| tmp.join("nothing-here").display().to_string());
        let plan = build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, None, &empty).unwrap();
        assert!(!plan.exec.iter().any(|p| p.starts_with(tmp.join("nothing-here"))));
        // A path inside the plugin folder, with a star.
        let inside = Permissions {
            exec: Some(ExecPermission::Programs(vec!["browsers/chromium-*".into()])),
            ..Permissions::default()
        };
        let plan = build(&request(&tmp, &program, &inside), &tmp.join("s"), Net::Closed, None, &no_env).unwrap();
        assert!(plan.exec.contains(&browsers.join("chromium-1255")));
        assert!(plan.exec.contains(&browsers.join("chromium-1300")));
        // The root, the home and the folders above it are refused as a variable's value, as for `fs`.
        let wide = |name: &str| match name {
            "GRAPHRT_PLUGIN_P__BROWSERS_DIR" | "HOME" => Some("/home/someone".to_owned()),
            _ => None,
        };
        let whole = Permissions {
            env: vec![variable.into()],
            exec: Some(ExecPermission::Programs(vec![format!("${{{variable}}}")])),
            ..Permissions::default()
        };
        let error = build(&request(&tmp, &program, &whole), &tmp.join("s"), Net::Closed, None, &wide).unwrap_err();
        assert!(error.contains("your home"), "{error}");
    }

    #[test]
    fn a_star_does_not_follow_a_symlink_out_of_the_plugin_folder() {
        let tmp = tempfile_dir("plan-exec-symlink");
        let program = script(&tmp, "run.sh", "#!/bin/sh\n");
        std::fs::create_dir_all(tmp.join("browsers")).unwrap();
        std::os::unix::fs::symlink("/usr", tmp.join("browsers").join("chromium-1")).unwrap();
        let star = Permissions {
            exec: Some(ExecPermission::Programs(vec!["browsers/chromium-*".into()])),
            ..Permissions::default()
        };
        let error = build(&request(&tmp, &program, &star), &tmp.join("s"), Net::Closed, None, &no_env).unwrap_err();
        assert!(error.contains("outside"), "{error}");
        // The entry without a star was refused already, and still is.
        let plain = Permissions {
            exec: Some(ExecPermission::Programs(vec!["browsers/chromium-1".into()])),
            ..Permissions::default()
        };
        assert!(build(&request(&tmp, &program, &plain), &tmp.join("s"), Net::Closed, None, &no_env).is_err());
        // A symlink in the part before the star leads out as well.
        std::os::unix::fs::symlink("/usr/lib", tmp.join("linked")).unwrap();
        let before =
            Permissions { exec: Some(ExecPermission::Programs(vec!["linked/*".into()])), ..Permissions::default() };
        let error = build(&request(&tmp, &program, &before), &tmp.join("s"), Net::Closed, None, &no_env).unwrap_err();
        assert!(error.contains("outside"), "{error}");
    }

    #[test]
    fn a_star_after_a_variable_that_names_a_wide_folder_grants_nothing() {
        let tmp = tempfile_dir("plan-exec-wide");
        let program = script(&tmp, "run.sh", "#!/bin/sh\n");
        let variable = "GRAPHRT_PLUGIN_P__BROWSERS_DIR";
        for entry in ["*", "chromium-*", "*/bin"] {
            let permissions = Permissions {
                env: vec![variable.into()],
                exec: Some(ExecPermission::Programs(vec![format!("${{{variable}}}/{entry}")])),
                ..Permissions::default()
            };
            for wide in ["/", "/home", "/home/someone"] {
                let env = |name: &str| match name {
                    "GRAPHRT_PLUGIN_P__BROWSERS_DIR" => Some(wide.to_owned()),
                    "HOME" => Some("/home/someone".to_owned()),
                    _ => None,
                };
                let error =
                    build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, None, &env).unwrap_err();
                assert!(error.contains("your home"), "{wide} {entry}: {error}");
            }
        }
        // A symlink inside the variable's folder leads out of it: refused, not followed.
        let folder = tmp.join("browsers");
        std::fs::create_dir_all(&folder).unwrap();
        std::os::unix::fs::symlink("/usr", folder.join("chromium-9")).unwrap();
        let permissions = Permissions {
            env: vec![variable.into()],
            exec: Some(ExecPermission::Programs(vec![format!("${{{variable}}}/chromium-*")])),
            ..Permissions::default()
        };
        let base = folder.display().to_string();
        let env = |name: &str| (name == variable).then(|| base.clone());
        let error = build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, None, &env).unwrap_err();
        assert!(error.contains("outside"), "{error}");
    }

    #[test]
    fn a_symlink_between_a_variables_folder_and_the_star_leads_nowhere_but_the_folder_itself_may_be_one() {
        let tmp = tempfile_dir("plan-exec-mid");
        let program = script(&tmp, "run.sh", "#!/bin/sh\n");
        let variable = "GRAPHRT_PLUGIN_P__BROWSERS_DIR";
        let real_folder = tmp.join("real-browsers");
        std::fs::create_dir_all(real_folder.join("mid").join("chromium-1")).unwrap();
        let permissions = Permissions {
            env: vec![variable.into()],
            exec: Some(ExecPermission::Programs(vec![format!("${{{variable}}}/mid/*")])),
            ..Permissions::default()
        };
        // `VAR/mid` is a symlink to `/usr`: the star would list `/usr`.
        let folder = tmp.join("browsers");
        std::fs::create_dir_all(&folder).unwrap();
        std::os::unix::fs::symlink("/usr", folder.join("mid")).unwrap();
        let base = folder.display().to_string();
        let env = |name: &str| (name == variable).then(|| base.clone());
        let error = build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, None, &env).unwrap_err();
        assert!(error.contains("outside"), "{error}");
        // The variable's own value is a symlink to a folder made for the plugin: the operator's choice, and it works.
        let link = tmp.join("link-to-browsers");
        std::os::unix::fs::symlink(&real_folder, &link).unwrap();
        let base = link.display().to_string();
        let env = |name: &str| (name == variable).then(|| base.clone());
        let plan = build(&request(&tmp, &program, &permissions), &tmp.join("s"), Net::Closed, None, &env).unwrap();
        assert!(plan.exec.contains(&real_folder.join("mid").join("chromium-1")), "{:?}", plan.exec);
    }

    #[test]
    fn a_star_never_matches_more_than_the_cap_or_leaves_its_folder() {
        let tmp = tempfile_dir("plan-exec-cap");
        let many = tmp.join("many");
        for index in 0..(MAX_GLOB_MATCHES + 8) {
            std::fs::create_dir_all(many.join(format!("v-{index:03}"))).unwrap();
        }
        let found = expand_glob(&many.join("v-*"));
        assert_eq!(found.len(), MAX_GLOB_MATCHES);
        assert!(found.iter().all(|p| p.parent() == Some(many.as_path())));
        // A star in a middle segment is one folder level, not a recursive search.
        std::fs::create_dir_all(many.join("v-000").join("deep").join("bin")).unwrap();
        let real = |paths: Vec<PathBuf>| paths.into_iter().filter(|p| p.exists()).count();
        assert_eq!(real(expand_glob(&many.join("v-*").join("bin"))), 0);
        assert_eq!(expand_glob(&many.join("v-000").join("*").join("bin")).len(), 1);
    }

    fn tempfile_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("graphrt-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(dir).unwrap()
    }
}
