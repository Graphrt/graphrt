# Plugin sandbox

A process plugin is a program that runs as your user. Without a sandbox it can
read `~/.ssh` and `~/.aws`, call any server, start any program and read the
environment of the process that started it, whatever its manifest says. A
plugin can instead declare what it needs, and graphrt confines the process to
exactly that when it starts it.

This page is for plugin authors and for operators who run plugins. The manifest
fields are in the [manifest reference](plugin-manifest.md#permissions).

## Declare what the plugin needs

```json
{
  "name": "acme-lookup",
  "runtime": "process",
  "command": "python3",
  "args": ["-u", "plugin.py"],
  "permissions": {
    "env": ["ACME_API_KEY"],
    "secret_names": ["acme_token"],
    "domains": ["api.acme.com", "*.cdn.acme.com", "db.acme.com:5432"],
    "fs": { "read": ["data"], "write": ["/var/lib/acme"] },
    "exec": ["git"]
  }
}
```

| Field | What the plugin may do |
| --- | --- |
| `domains` | Open TCP connections to these hosts and no others (a guard, not a wall against a hostile plugin). `host` means port 443, `host:port` another port, `*.suffix` any subdomain of `suffix` (not `suffix` itself, and not a suffix other people can register: `*.com`, `*.co.uk`, `*.amazonaws.com`, `*.github.io` are refused, name the host). Needs HTTPS through the proxy, see below. |
| `fs.read` | Read these folders or files. Absolute, or relative to the plugin directory. |
| `fs.write` | Read and write these folders. |
| `exec` | `false`: no other program. A list of names (looked up on `PATH`) or absolute paths: those programs. `true`: any program. |
| `env` | The host variables the process receives (as before). |
| `secrets` / `secret_names` | The plaintext secrets the plugin receives, for a trusted plugin: `true` all of them, or the listed names only. Others stay `******`. A name is the last part of the selector (`user_jwt` for `{{#start.user_jwt#}}`) and the key of a tool call `context`. |

**What this protects from.** Files, the environment of graphrt and secrets
are confined by the kernel, also against a hostile plugin. `domains` and `exec`
are weaker, see [What it does not do](#what-it-does-not-do): treat them as a guard
that keeps an honest plugin, or one with a bug or a hijacked dependency, to what it
declared. For plugins of people you do not trust, add a container or a virtual
machine.

A plugin always has, without declaring them: read access to its own directory
and to the system's libraries, certificates and name resolution files, write
access to a private scratch directory (`$TMPDIR` points at it, and it is removed
when the process ends), the files graphrt exchanges with it
(`permissions.files`), and the right to start its own `command` and the
interpreter of its script.

A manifest **declares** a sandbox when it has `domains`, `fs` or `exec`.
`"exec": false` is the shortest way to opt in with nothing extra: no network, no
other programs, only the plugin's own directory. `network: true` and `env` alone
declare nothing a sandbox can use.

Rules to follow:

- **Reach the network through the proxy.** With `domains`, graphrt sets
  `HTTPS_PROXY` (and `HTTP_PROXY`, `ALL_PROXY`, lowercase too) to a proxy on
  127.0.0.1 and the only TCP connection the process may open is to that proxy.
  Python's `requests` and `urllib`, `httpx`, Go's `net/http`, `curl` and Node 24
  (`NODE_USE_ENV_PROXY=1` is set) honour it. A client that ignores proxy
  variables cannot connect at all. Plain `http://` is refused (the proxy tunnels
  `CONNECT` only), so use `https://`. UDP is blocked, and name resolution happens
  in the proxy, so the plugin needs no DNS.
- **Private addresses are refused.** A declared name that resolves to a loopback,
  private or link local address (`169.254.169.254`) is refused. Declare
  `localhost:8080` or an IP literal on purpose to reach this machine.
- **`network: true` without `domains`** leaves the network open (the old
  meaning). With `domains` the list wins.
- **No `inherit_env`.** A manifest that declares a sandbox and sets
  `inherit_env: true` does not load, because it would hand over the host
  environment.
- **Python caches.** The plugin directory is read only, so
  `PYTHONDONTWRITEBYTECODE=1` is set.

An older graphrt refuses a manifest with these keys (unknown keys are errors),
so set `min_graphrt_version` to the first release that has the sandbox (see
`CHANGELOG.md`) and the error says to upgrade instead of naming a key.

## Modes

`--plugin-sandbox off|warn|enforce` (or `GRAPHRT_PLUGIN_SANDBOX`) sets what
the host does. The default is `warn`.

| Mode | Plugin that declares a sandbox | Plugin that declares none |
| --- | --- | --- |
| `off` | Runs as before, nothing is said. | Same. |
| `warn` (default) | Runs confined. If this host cannot confine it, it runs unconfined and says the declaration is **not enforced**. | Runs as before, with a warning that it has every access of your user. |
| `enforce` | Runs confined, or does not load. | Does not load. |

So existing plugins keep working, authors get a warning to add declarations, and
an operator who wants every process plugin to declare and be confined turns on `enforce`. That is not a guarantee against a hostile plugin: `domains` and `exec` stay guards for honest plugins. Warnings show in
`graphrt plugin list` and when a workflow loads the plugin. A sandbox that
cannot be set up at start time (no proxy port, no scratch directory) stops the
start. The plugin never runs unconfined when it was loaded to run confined.

## Where it works

| System | Today |
| --- | --- |
| Linux, kernel 5.13 or newer with Landlock | Files, secrets, the environment, no sockets without a declaration. `domains` and `exec` as guards. |
| Linux, kernel 6.7 or newer | Also `domains` (Landlock can limit TCP ports from that version). |
| macOS, Windows | No sandbox yet. A plugin that declares permissions loads with a warning that they are **not enforced**, and `enforce` refuses it. |
| Builds without the `plugin-sandbox` feature (the slim images) | They do not know the keys: a manifest with `domains`, `fs`, `exec` or `secret_names` is refused as an unknown field, like on an old graphrt. Run those plugins with a full build, or in a container. |

Landlock is a kernel feature, so it needs no root, no helper binary and no
container runtime. `cat /sys/kernel/security/lsm` should list `landlock`. Most
current distributions enable it. On a host that does not, `warn` reports that
the declaration is not enforced and `enforce` refuses the plugin.

## How it works

On Linux graphrt starts the plugin through itself:
`graphrt __plugin-sandbox-exec python3 -u plugin.py`. That helper process

1. sets Landlock rules: read the system folders, the plugin directory and
   `fs.read`, read and write the scratch directory and `fs.write`, start the
   plugin's program and `exec`, and connect to one TCP port (the proxy) or none
   at all (see the limit of that below), and cannot signal or connect to abstract sockets of processes outside
   the sandbox on kernels that support it (Linux 6.12);
2. installs a seccomp filter that refuses every socket family but the ones
   the plugin may use, anything but plain TCP on those (no UDP, SCTP, MPTCP),
   `io_uring`, and `ptrace`, `mount`, `unshare`, `bpf`, `perf_event_open`, kernel
   module and keyring calls, then
3. replaces itself with the plugin, with the environment the manifest gives it. The
   helper itself starts with an empty environment, so nothing the manifest sets
   (`LD_PRELOAD`) runs before the confinement. Both are inherited by everything the plugin
   starts and cannot be lifted, and the helper fails closed: if either cannot be
   fully applied the plugin does not run.

The scratch directory and the proxy live as long as the process.

### Why this and not another way

| Option | Verdict |
| --- | --- |
| **Landlock plus seccomp (chosen)** | In the kernel, unprivileged, nothing to install, works under containers and for any language, fine grained for files and TCP ports, cost of a few milliseconds per start. Needs a recent kernel for ports. Domains need a proxy. |
| bubblewrap | Strong (mount and network namespaces) but an external program, and user namespaces are disabled by AppArmor on Ubuntu 24.04 and in many containers. Filtering by domain still needs a proxy. |
| WebAssembly | Already how `runtime: wasm` plugins run, with no files and a host mediated `http`. It is not an option for Python and Node plugins, which are what the catalog holds, without porting them. |
| A proxy alone | Plugins that ignore proxy variables go straight out. Only a kernel rule makes the proxy the only way. |
| A virtual machine or container per plugin | The strongest and heavy: seconds of startup and an engine to install. Not for a small local runtime. |

### What it does not do

- **`domains` is not a wall.** Landlock limits TCP connections by port, not by
  address. The plugin may connect to the proxy's port on any address, so a
  hostile plugin can reach a server that listens on that port (it is
  announced in `HTTPS_PROXY`), and nothing checks the host name then. The proxy
  decides for every client that goes through it, and a plugin that follows
  `HTTPS_PROXY` cannot get to a host that is not declared by mistake. A real
  boundary needs a network namespace (not available without privileges on many
  systems) or a virtual machine. The warning that `plugin list` and `run` print
  says so.
- **`exec` is a guard rail.** Landlock controls `execve`, not the dynamic loader
  mapping a binary it can read, and a program can be copied into memory (`memfd`).
  What a plugin starts that way is confined by the same rules and filters, so it
  gains nothing the plugin did not have. `exec` stops accidental and sloppy shell
  outs and keeps the declaration honest.
- The proxy does not look inside TLS. It decides by the host name the plugin asks
  for, so a plugin allowed to reach a server can send that server anything.
- **Unix sockets by path** (`docker.sock`, the D-Bus bus, `ssh-agent`) are blocked
  everywhere: with Landlock 9 the kernel only lets a plugin reach sockets under its
  writable folders, and before that graphrt refuses `socket(AF_UNIX)` (plugins have
  `socketpair`, `pipe` and their own stdio). Abstract sockets are scoped from Landlock 6.
- **io_uring is refused**, because `IORING_OP_SOCKET` makes sockets that skip the
  rules on the `socket` call. MPTCP and SCTP are refused too: Landlock does not
  count them as TCP.
- Before Landlock 3 (Linux 6.2) graphrt also refuses `truncate` and `ftruncate`,
  which that kernel does not control.
- **Not covered yet:** `clone` with `CLONE_NEWUSER` (only `unshare` and `setns` are refused, so a plugin can still make a user namespace without capabilities), `memfd_create`, the x32 system call ABI on x86 kernels built with it, and
  CPU, memory and time. `limits.timeout_ms` and the process group kill still apply.
- A plugin can still use what it is given: a secret it may read can be sent to a
  declared host.

## Try it

```sh
graphrt plugin list --plugin-sandbox enforce
graphrt plugin run acme-lookup lookup --plugin-sandbox enforce --input id=42
```

In the graphrt repository, `crates/graphrt-cli/tests/plugin_sandbox.rs` is a
Python plugin that tries to read a key, reach the network around the proxy with
sockets other than plain TCP, start programs and read the host's environment, with
the manifest of each case. It does not try to reach another address on the proxy's port,
which is the known gap of `domains`.

## For the marketplace review (proposal, not implemented)

The declaration is data a review can use: show `domains`, `fs` and `exec` in the
review report, and ask the human reviewer only about what widens between versions
(`compare(approved, new)` can include the permissions). Do **not** publish a version
automatically because its declared permissions are the same or narrower: `domains` and
`exec` are guards for honest plugins, so a hostile plugin with identical permissions would
pass. Automatic publishing would need a boundary that holds against a hostile plugin
(a network namespace or a virtual machine) and a record of the permissions a person approved,
and is left for later.
