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
    "exec": ["git"],
    "display": false
  }
}
```

| Field | What the plugin may do |
| --- | --- |
| `domains` | Open TCP connections to these hosts and no others. With bubblewrap installed this is a boundary (the plugin runs in a network namespace and the proxy is its only way out), without it a guard for honest plugins, see [Two levels](#two-levels-isolated-and-guard). `host` means port 443, `host:port` another port, `*.suffix` any subdomain of `suffix` (not `suffix` itself, and not a suffix other people can register: `*.com`, `*.co.uk`, `*.amazonaws.com`, `*.github.io` are refused, name the host). Needs HTTPS through the proxy, see below. |
| `fs.read` | Read these folders or files. Absolute, relative to the plugin directory, or `${NAME}` (see below). |
| `fs.write` | Read and write these folders. Same forms. |
| `exec` | `false`: no other program. A list of names (looked up on `PATH`), absolute paths, paths inside the plugin directory or `${NAME}` folders as `fs` has them (a `*` may stand for part of one folder name, see [Versioned folders](#versioned-folders-in-exec)): those programs. `true`: any program. |
| `display` | `true`: talk to the display server of the session graphrt runs in, so a headed browser can open its window. See [Windows: `display`](#windows-display). |
| `env` | The host variables the process receives (as before). |
| `secrets` / `secret_names` | The plaintext secrets the plugin receives, for a trusted plugin: `true` all of them, or the listed names only. Others stay `******`. A name is the last part of the selector (`user_jwt` for `{{#start.user_jwt#}}`) and the key of a tool call `context`. |

**What is a boundary and what is a guard.** Files, the environment of graphrt and secrets
are confined by the kernel, also against a hostile plugin. So is the network of a plugin
with `domains` when it runs in the isolated level (below). The network at the guard level
and `exec` are weaker, see [What it does not do](#what-it-does-not-do): treat them as a
guard that keeps an honest plugin, or one with a bug or a hijacked dependency, to what it
declared. For plugins of people you do not trust, add a container or a virtual
machine.

`${NAME}` (or `${NAME}/sub`) in `fs.read` and `fs.write` is a folder chosen by the person who runs
the plugin: the value of the variable `NAME` in graphrt's own environment. `NAME` is in graphrt's
namespace, `GRAPHRT_PLUGIN_<PLUGIN>__<WHAT>_DIR` with a **double** `_` after the plugin name
(`GRAPHRT_PLUGIN_ACME__UPLOAD_DIR` for the plugin `acme`, `GRAPHRT_PLUGIN_ACME_FILES__OUTPUT_DIR` for `acme-files`).
`<PLUGIN>` is the plugin name in capitals with each `-` as `_`. The `__` ends the name, so a name that begins with
another's (`openai` and `openai-audio`, `dropbox` and `dropbox-sign`, `replicate` and `replicate-video`) never
reaches the other's folder: `GRAPHRT_PLUGIN_OPENAI__UPLOAD_DIR` is `openai`'s and `GRAPHRT_PLUGIN_OPENAI_AUDIO__UPLOAD_DIR`
is `openai-audio`'s, and graphrt reads the owner back from the name and requires it to be the plugin that asks. For that
to map one to one, a plugin that uses a folder variable cannot have a `_` or two `-` in a row in its name. The variable must be listed in `env`, so the plugin is told the
same folder it may use. Nothing else is accepted: any other name is something another program or the system defined
(`HOME`, `NVM_DIR`, `AZURE_CONFIG_DIR`, `GH_CONFIG_DIR`, `SSH_AUTH_SOCK`) that the author of the manifest picked, and
the person never decided that it names a folder for this plugin. Setting `GRAPHRT_PLUGIN_ACME__UPLOAD_DIR` is that
decision. The variables graphrt itself reads (`GRAPHRT_PLUGIN_PATH`, `GRAPHRT_PLUGIN_INDEX`, ...) do not end in `_DIR`.
`graphrt plugin list` shows the folder each variable resolves to here. A variable that
is not set, or is not an absolute path, grants nothing, and a value that is the root, your home or a folder
above it stops the start with a message (a subfolder of your home is fine). A relative `fs` entry that is
a symlink leading out of the plugin's folder is refused for the same reason.

A plugin always has, without declaring them: read access to its own directory
and to the system's libraries, certificates and name resolution files, write
access to a private scratch directory (`$TMPDIR` points at it, and it is removed
when the process ends), the files graphrt exchanges with it
(`permissions.files`), and the right to start its own `command` and the
interpreter of its script.

A manifest **declares** a sandbox when it has `domains`, `fs` or `exec`. `display` only loosens a sandbox, so
alone it declares nothing.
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

## Two levels: isolated and guard

A plugin with `domains` is confined in one of two ways, and graphrt says which in the
warning next to the plugin.

| Level | What it is | `domains` is |
| --- | --- | --- |
| **isolated** | The plugin runs in a network namespace made by [bubblewrap](https://github.com/containers/bubblewrap) (`bwrap`), on top of the kernel rules of the guard level. The namespace has a loopback and nothing else. The only way out is a forwarder on `127.0.0.1:3128` inside it that carries the connection to graphrt's proxy over a Unix socket in a directory the plugin cannot reach. | **a boundary.** Whatever the plugin does, no address outside the namespace is reachable except through the proxy, which only tunnels the declared hosts. |
| **guard** | Landlock and seccomp only. The proxy listens on `127.0.0.1` and the plugin may connect to its port. | **a guard** for honest plugins. Landlock limits TCP by port, not address, so a hostile plugin can reach a server that listens on that port elsewhere. |

`--plugin-sandbox-level auto|guard` (or `GRAPHRT_PLUGIN_SANDBOX_LEVEL`, default `auto`):

- `auto` uses the isolated level whenever bubblewrap works on this machine, in `warn` and in
  `enforce`. If it does not, `warn` runs the plugin at the guard level and says what to install.
  **`enforce` refuses the plugin** with the same message, because `enforce` promises a boundary.
- `guard` never uses bubblewrap for the network of `domains` (a plugin with `display` still gets its own pid
  namespace when bubblewrap works, see below). It is the explicit way to say "I accept that `domains` only
  keeps an honest plugin to its hosts", for `enforce` on a machine without bubblewrap.

A plugin without `domains` needs no bubblewrap: its network is closed by seccomp, which holds
against a hostile plugin.

**Installing it.** `apt install bubblewrap` (Debian, Ubuntu), `dnf install bubblewrap` (Fedora,
RHEL), `apk add bubblewrap` (Alpine), `pacman -S bubblewrap` (Arch). It needs unprivileged user
namespaces. On Ubuntu 24.04 AppArmor restricts them (`kernel.apparmor_restrict_unprivileged_userns`).
The `bubblewrap` package ships a profile that allows `bwrap`, or set the sysctl to `0`. In a
container they need a seccomp profile that allows them. graphrt tries `bwrap` once, the way it will
start a plugin, and prints what failed. The probe must see what only a namespace of its own shows (the
loopback interface and nothing else), so a program called `bwrap` that does not isolate is not used.
`bwrap` is looked for in `/usr/bin`, `/bin` and `/usr/local/bin`, owned by root and not writable by others, never
on `PATH`. `GRAPHRT_BWRAP` names another one by absolute path and is held to the same rule (a file owned by root that no one else
can write, in folders that are root's and closed too, found through any link once and used as that real file) and the
same probe. A `bwrap` in a home directory or a project is not accepted, whoever sets the variable:
put it where root owns it, or use `--plugin-sandbox-level guard`.
`bwrap` runs with `--die-with-parent`: the plugin, its forwarder and the namespace end with graphrt, also when
graphrt is killed or a timeout ends the call.

## Versioned folders in `exec`

A browser installed by a tool lives in a folder with a version in its name (`chromium-1255`), which changes with every
update. An `exec` entry can name it with the same folder variables `fs` has, and with a `*` for the part that changes:

```json
{
  "permissions": {
    "env": ["GRAPHRT_PLUGIN_BROWSER__BROWSERS_DIR"],
    "display": true,
    "exec": ["${GRAPHRT_PLUGIN_BROWSER__BROWSERS_DIR}/chromium*-*"]
  }
}
```

- `${NAME}` and `${NAME}/sub` are the folder the person who runs graphrt sets in that variable, listed in `env` and
  named after the plugin, exactly as for `fs`. A variable that is not set grants nothing. A folder that names the
  root or the person's home is refused. A name with a `/` that does not start with it (`browsers/chromium-*`) is inside the plugin directory, and a bare name is looked up on `PATH`.
- `*` stands for any run of characters inside one folder name (`chromium-*` is `chromium-1255` and `chromium-1300`,
  `chromium*-*` also `chromium_headless_shell-1255`). It does not cross a `/`, there is no `**` and no other pattern
  character, and a pattern gives at most 32 folders. A pattern that matches nothing grants nothing and says so, and the
  plugin still starts: a browser that is not installed is not an error of the manifest.
- A folder entry grants the whole folder to read and run (a browser needs its libraries and resources next to it), where a path to one program grants that program.
- `..` is refused, and a `*` is allowed after a folder variable or in a path inside the plugin directory only: a
  program name (`g*t`) or an absolute path (`/usr/bin/g*`) stays what it was.

## Windows: `display`

A plugin that opens windows, such as a headed browser, has to talk to the display server of the session. Under the
rules above it cannot: it has no Unix sockets (X11 is one), no way to read the server's authority file, and the
programs it starts cannot read their own `/proc` entry, which a browser needs.

```json
{
  "permissions": {
    "display": true,
    "fs": { "read": ["${GRAPHRT_PLUGIN_BROWSER__INSTALL_DIR}"] },
    "exec": ["/opt/browser/chrome", "/opt/browser/chrome_crashpad_handler"]
  }
}
```

`display: true` is one line, and graphrt works out the rest **from its own environment**, never from the manifest:

| What | From | Granted |
| --- | --- | --- |
| The X11 socket | `$DISPLAY` (`:99`, `:0.1`, `unix:3`), at `/tmp/.X11-unix/X<n>` | Connecting to that one socket. A remote server (`host:0`) is not allowed: X over TCP does not go through the proxy. |
| The Wayland socket | `$WAYLAND_DISPLAY` in `$XDG_RUNTIME_DIR`, or an absolute path | Connecting to that one socket. |
| The authority file | `$XAUTHORITY`, else `~/.Xauthority` when it exists | Reading that one file, and the plugin is given `XAUTHORITY` for it. |
| Variables | `DISPLAY`, `XAUTHORITY`, `WAYLAND_DISPLAY`, `XDG_RUNTIME_DIR` | The plugin starts with the ones that apply, without listing them in `env`. |

The window of the plugin is not a way to the rest of your files, programs or network: those stay what `fs`, `exec`,
`domains` and `network` say. A browser also needs the folder it lives in under `fs.read` and its programs under
`exec` (a browser starts its crash handler and, with a sandbox of its own, itself again).

**What it costs.** X11 has no isolation between its clients: whoever can connect can read every window of that
server and send keys and clicks to them, whatever the sandbox says. So `display` is as strong as the server you
point it at. Start graphrt with `DISPLAY` set to a dedicated server (`Xvfb :99`, Xephyr, or a VNC server) and the
plugin sees only what runs there. `graphrt plugin list` says this next to the plugin, and the install review shows
`display` as a grant (a version that adds it stops until approved, like a new domain).

**Kernels and the guard level.** The kernel can say which Unix sockets a process may connect to from Landlock 9
(`graphrt plugin list` prints the version it found). With it, `display` is a boundary: the plugin reaches the display
socket and the ones under its writable folders, nothing else. Without it, a plugin that may use one Unix socket may
use every one it can open (Docker, the D-Bus bus, `ssh-agent`), so `display` is a **guard** there, and:

- `warn` (the default) runs the plugin and says so next to it.
- `enforce` refuses it, with the message to use `--plugin-sandbox-level guard` if you accept that.

**Bubblewrap.** With [bubblewrap](#two-levels-isolated-and-guard) installed a plugin with `display` runs in a pid
namespace of its own, and in a network namespace too when it has no network at all. That gives it two things it needs:

- a `/proc` that holds only its own processes, which graphrt can then let it read whole. Without it the rules name
  the `/proc/<pid>` of the plugin's first process and the programs it starts (a browser's renderers and crash
  handler) cannot read their own, and Chromium does not start.
- no host abstract sockets. X11 clients (libxcb) try the server's abstract socket first and give up on any error but
  "not there", and Landlock's scope on abstract sockets answers "not allowed". In a namespace the socket is simply not
  there and they use the one by path. Without a network namespace (a plugin with `network: true` or no bubblewrap)
  that scope is left off for a plugin with `display`, so it can also reach the abstract sockets of this machine (the
  D-Bus bus has one). `graphrt plugin list` says so next to the plugin when that is the case here. A plugin that does
  not need the network should not declare `network: true` for that reason.

Without bubblewrap `plugin list` says what is missing. It was measured with Chromium (Playwright's) headed on Xvfb:
with the manifest above and bubblewrap the window opens, without `display` it does not, and without bubblewrap the
browser exits at once on its `/proc` entry.

## Modes

`--plugin-sandbox off|warn|enforce` (or `GRAPHRT_PLUGIN_SANDBOX`) sets what
the host does. The default is `warn`.

| Mode | Plugin that declares a sandbox | Plugin that declares none |
| --- | --- | --- |
| `off` | Runs as before, nothing is said. | Same. |
| `warn` (default) | Runs confined. If this host cannot confine it, it runs unconfined and says the declaration is **not enforced**. | Runs as before, with a warning that it has every access of your user. |
| `enforce` | Runs confined, or does not load. With `domains`, at the isolated level, unless `--plugin-sandbox-level guard`. | Does not load. |

So existing plugins keep working, authors get a warning to add declarations, and
an operator who wants every process plugin to declare and be confined turns on `enforce`. Warnings show in
`graphrt plugin list` and when a workflow loads the plugin. A sandbox that
cannot be set up at start time (no proxy port, no scratch directory) stops the
start. The plugin never runs unconfined when it was loaded to run confined.

## Where it works

| System | Today |
| --- | --- |
| Linux, kernel 5.13 or newer with Landlock | Files, secrets, the environment, no sockets without a declaration. `exec` as a guard. |
| Linux, with bubblewrap | Also `domains` as a boundary (the isolated level). Works from kernel 5.13, it does not need Landlock's port rules. |
| Linux, kernel with Landlock 9 | Also `display` as a boundary (the display's socket and no other Unix socket by path). |
| Linux, kernel 6.7 or newer, without bubblewrap | `domains` as a guard (Landlock can limit TCP ports from that version). `enforce` refuses unless `--plugin-sandbox-level guard`. |
| macOS, Windows | No sandbox yet. A plugin that declares permissions loads with a warning that they are **not enforced**, and `enforce` refuses it. See [macOS and Windows](#macos-and-windows). |
| Builds without the `plugin-sandbox` feature (the slim images) | They do not know the keys: a manifest with `domains`, `fs`, `exec` or `secret_names` is refused as an unknown field, like on an old graphrt. Run those plugins with a full build, or in a container. |

Landlock is a kernel feature, so it needs no root, no helper binary and no
container runtime (bubblewrap is the only thing the isolated level adds). `cat /sys/kernel/security/lsm` should list `landlock`. Most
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

At the isolated level graphrt starts that helper inside `bwrap --unshare-net --unshare-pid
--unshare-ipc --unshare-uts --bind / / --proc /proc --dev /dev`: the same files, a new network
namespace, a new `/proc` (the host's processes are not in it) and `/dev`. Before it confines itself
the helper starts the forwarder, a copy of the graphrt executable that listens on `127.0.0.1:3128`,
then keeps only the right to use the proxy's socket (Landlock), and says `ready`. Landlock and
seccomp then apply to the plugin as at the guard level, so the isolated level is the guard plus the
namespace, never less. The namespace ends with the plugin and takes the forwarder with it.

The scratch directory and the proxy live as long as the process. Each of them has a lock file next to it
(`<directory>.lock`, outside what the plugin can write) that its process holds while it lives, so the directories a killed graphrt left behind are removed by the next start (once per run, only those
of the same user whose lock nobody holds). The lock is opened without waiting and without following a link, and
only a regular file counts, so nothing a plugin puts in place of it can stop a start.

### Why this and not another way

| Option | Verdict |
| --- | --- |
| **Landlock plus seccomp (chosen)** | In the kernel, unprivileged, nothing to install, works under containers and for any language, fine grained for files and TCP ports, cost of a few milliseconds per start. Needs a recent kernel for ports. Domains need a proxy. |
| **bubblewrap, for the network of plugins with `domains` (chosen as the upper level)** | A network namespace closes the whole class of network bypasses: there is no address to reach. It is an external program and needs user namespaces (blocked by AppArmor on Ubuntu 24.04 until its profile or the sysctl allows them, and in many containers), so it is the level `auto` picks when it works, never a requirement for files. Filtering by domain still needs the proxy, which the namespace makes unavoidable. |
| `unshare` by graphrt itself | `unshare(CLONE_NEWUSER\|CLONE_NEWNET)` is what bubblewrap does, but it needs `unsafe` (forbidden here) or a re-exec through a helper, and it fails on the same machines. Reusing a tool that is in every distribution is smaller. |
| WebAssembly | Already how `runtime: wasm` plugins run, with no files and a host mediated `http`. It is not an option for Python and Node plugins, which are what the catalog holds, without porting them. |
| A proxy alone | Plugins that ignore proxy variables go straight out. Only a kernel rule makes the proxy the only way. |
| A virtual machine or container per plugin | The strongest and heavy: seconds of startup and an engine to install. Not for a small local runtime. |

### What it does not do

- **`domains` at the guard level is not a wall.** Landlock limits TCP connections
  by port, not by address. The plugin may connect to the proxy's port on any
  address, so a hostile plugin can reach a server that listens on that port (it is
  announced in `HTTPS_PROXY`), and nothing checks the host name then. The proxy
  decides for every client that goes through it, and a plugin that follows
  `HTTPS_PROXY` cannot get to a host that is not declared by mistake. The warning
  that `plugin list` and `run` print says so, and says to install bubblewrap. At
  the isolated level this gap does not exist.
- **`domains` at the isolated level** holds against a plugin that runs code in its
  own process. It does not hold if the kernel, bubblewrap or the namespace code has
  a bug, as for any sandbox that shares the kernel (a virtual machine does not
  share it). The proxy does not look inside TLS, see below.
- **`exec` is a guard rail, also at the isolated level.** Landlock controls `execve`,
  not the dynamic loader mapping a binary it can read (`ld.so /path/to/binary`), and a
  program can be copied into memory (`memfd`) or written to the scratch folder and
  loaded the same way. Stopping that needs the folders a plugin writes to to be
  mounted `noexec` and every readable binary to be hidden, and bubblewrap has no
  `noexec` option. What a plugin starts that way is confined by the same rules and
  filters (and, with `domains`, sits in the same network namespace), so it gains nothing
  the plugin did not have. `exec` stops accidental and sloppy shell outs and keeps the
  declaration honest.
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
- **Not covered yet:** `clone` with `CLONE_NEWUSER` (only `unshare` and `setns` are refused, so a plugin can still make a user namespace without capabilities, and inside it the plugin has no network beyond the one it is already in), `memfd_create`, the x32 system call ABI on x86 kernels built with it, and
  CPU, memory and time. `limits.timeout_ms` and the process group kill still apply.
- A plugin can still use what it is given: a secret it may read can be sent to a
  declared host.

## macOS and Windows

There is no sandbox on macOS or Windows yet, and graphrt says so instead of looking safe:

- a plugin that declares `domains`, `fs` or `exec` loads with a warning that the declaration is
  **not enforced** and runs with every access of your user (`warn`), or does not load (`enforce`),
  and the message names what to do: run on Linux or in a Linux container or virtual machine.
- The declaration is still read, shown and compared on update (see below), so a manifest written for
  Linux is the same on every system.

What exists for them and was not wired in: macOS has `sandbox-exec` (Seatbelt) profiles, which
can limit files, programs and the network address of a connection (the proxy's `127.0.0.1:port`
would be a boundary there, not a guard). It is deprecated by Apple, and a profile that is wrong
fails open or breaks the plugin, so it is not shipped without a macOS machine that tests every
denial the way `crates/graphrt-cli/tests/plugin_sandbox.rs` does on Linux. Windows has AppContainer
and job objects (job objects limit processes and memory, not files or addresses). Both are tracked
as the next slice.

## Permissions approved at install

graphrt keeps, per plugin, the permissions a person approved: those of the installed version,
in the state directory next to the plugin folder (`~/.graphrt/plugins-state/<name>.json`, never
inside the folder the plugin can write to). `graphrt plugin install` compares every other version
to them, from the catalog, a git repository or a folder:

```text
$ graphrt plugin install acme@1.1.0
error: `acme` 1.1.0 asks for more permissions than 1.0.0, which you approved:
  + domain evil.example
  + exec any program
the installed version stays. Review the changes, and if you accept them install again with `--approve-permissions`, or approve each line with --approve-permissions="domain evil.example" --approve-permissions="exec any program"
```

- The **first install** shows the permissions it asks for and records them: choosing to install
  is the approval.
- The **same or fewer** permissions install, and say what was dropped. The smaller set is the new
  baseline, so a dropped domain that comes back is a question again.
- **More** stops, before the installed copy is touched, until `--approve-permissions`. More is a
  new line (a domain, a folder, a program, `network`, a secret name, `env`), a wider one (`exec: true`
  where there was a list, `secrets: true` where there were names), or **no declaration** where there
  was one: that plugin runs unconfined in `warn`. Domains and folders are compared as written, not
  by prefix or wildcard: being asked once too often costs less than missing a widening.
- A plugin installed **before** this record exists is compared to what is installed now.
- **Approve line by line** when you want the approval to match what you read: the refusal ends with one
  `--approve-permissions="<line>"` per line added, and an install that names only some of them stops again and says
  which are missing. So a version that changed between the refusal and the second install (a new release, another
  mirror) never gets a line through that nobody saw. `--approve-permissions` alone still approves every line shown.
- **A folder that changed after its install.** Whatever replaces or edits an installed plugin folder without
  `graphrt plugin install` (a copy over it, a `git pull` in it, the Desktop app or an embedder that installs through
  the `graphrt-plugin` functions without the `_with` review, an edit by hand) is compared too, when graphrt loads the
  plugin: a manifest that asks for more than was approved is **not loaded**, and `graphrt plugin list` says why:

  ```text
  $ graphrt plugin list
  NAME                  VERSION     RUNTIME   NODES / TOOLS
  acme                                        ERROR: not loaded: its manifest asks for more permissions than were
  approved for version 1.0.0 (2026-12-10T09:40:35Z), so the folder changed after its install: + exec curl; review
  them, then `graphrt plugin approve acme`, or `graphrt plugin install` a version you trust
  ```

  `graphrt plugin approve acme` shows the lines added and approves them, `graphrt plugin approve acme "exec curl"`
  only when that names every line added. Asking for the same or less loads as before. A plugin with no approval on
  record (loaded straight from a `--plugins` folder or `GRAPHRT_PLUGIN_PATH` that graphrt never installed into) has
  nothing to be compared to.
- `graphrt plugin remove` forgets the approval.

This is the data the marketplace review can use too: the permissions of a version against the
approved ones is `graphrt_plugin::approval::diff`. Publishing automatically because the
declared permissions did not change would still need a boundary that holds against a hostile
plugin for every permission (at the isolated level `domains` is one, `exec` is not) and is left for later.

## Try it

```sh
graphrt plugin list --plugin-sandbox enforce
graphrt plugin run acme-lookup lookup --plugin-sandbox enforce --input id=42
```

In the graphrt repository, `crates/graphrt-cli/tests/plugin_sandbox.rs` is a
Python plugin that tries to read a key, reach the network around the proxy with
sockets other than plain TCP, start programs and read the host's environment, with
the manifest of each case, and the same for the isolated level (a network namespace that
shows `lo` only, the tunnel through the forwarder, `enforce` without bubblewrap). Its
isolated tests need bubblewrap and fail on CI when it does not work. The `display` tests start an Xvfb server (a
raw X11 handshake, and a headed Chromium from the Playwright cache when there is one) and skip without it. It does not try
to reach another address on the proxy's port at the guard level, which is the known gap there:
`bwrap` itself is shown to hide a server of the host in `plugin_sandbox/isolate.rs`, with a control that
reaches it without the namespace.
