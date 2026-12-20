# Plugin manifest specification

**Manifest format 1** (`protocol_version: 1`). JSON Schema:
[`schemas/plugin-manifest.schema.json`](schemas/plugin-manifest.schema.json).

This is the reference for `graphrt-plugin.json` / `graphrt-plugin.yaml`, written
from the parser in `crates/graphrt-plugin/src/manifest.rs`. For a tour of
plugins, the JSON-RPC protocol and the security model, see
[Plugins](plugins.md).

## Files

A plugin is a directory holding one manifest, looked up in this order:
`graphrt-plugin.json`, `graphrt-plugin.yaml`, `graphrt-plugin.yml`. Relative
paths in the manifest (`command` with a separator, `cwd`, `module`,
`checksums` keys) resolve against that directory.

JSON and YAML manifests follow the same rules: YAML is read into the same JSON
data model first, with YAML 1.2 boolean spellings only (`true` / `false`;
`yes`, `no`, `on` and `off` are strings).

## Strictness

- **Unknown keys are errors** in the manifest itself, `permissions`, `limits`,
  each `nodes[]` entry and each `outputs[]` entry, so a typo such as `comand`
  or `streming` fails at load time instead of being ignored. Tool entries and
  `handles` objects ignore unknown keys.
- Because of that, a JSON manifest **cannot carry a `$schema` key**. Map the
  schema in your editor instead (see [Editor setup](#editor-setup)).
- Fields typed `string | null` below accept `null` (same as omitting them).
  Plain `string`, `boolean`, `array` and `object` fields do not accept `null`.
- Integers must be non-negative whole numbers.
- A manifest is loaded in two steps: parsing (types, unknown keys, runtime
  fields), then [validation](#validation-rules) (names, kinds, limits, paths).
  Either step failing makes the plugin fail to load; `graphrt plugin list`
  shows the error and other plugins keep working.

## Top-level fields

| Field | Type | Default | Constraints |
| --- | --- | --- | --- |
| `name` | string | required | `[a-z0-9_-]{1,64}`. The plugin id: node kinds start with `<name>.`, tools are offered under provider `<name>`, and `graphrt plugin install` installs into `<dir>/<name>`. |
| `version` | string | `""` | Free-form for the host. The graphrt-plugins catalog requires semver (`MAJOR.MINOR.PATCH[-pre]`). |
| `description` | string | `""` | Shown by `graphrt plugin list` and `info`. |
| `author` | string \| null | `null` | |
| `license` | string \| null | `null` | SPDX expression recommended. |
| `homepage` | string \| null | `null` | |
| `protocol_version` | integer | `1` | Must equal the host's version, currently `1`. See [Compatibility](#compatibility-policy). |
| `min_graphrt_version` | string \| null | `null` | Oldest graphrt that loads the plugin, `MAJOR.MINOR.PATCH` (e.g. `1.0.0`). See [Minimum graphrt version](#minimum-graphrt-version). |
| `runtime` | string | required | `process`, `http`, `wasm` or `mcp`. Selects which [runtime fields](#runtime-fields) apply. |
| `permissions` | object | all off | See [`permissions`](#permissions). |
| `limits` | object | defaults below | See [`limits`](#limits). |
| `checksums` | object | `{}` | See [`checksums`](#checksums). |
| `nodes` | array | `[]` | [Node descriptors](#nodes). |
| `tools` | array | `[]` | [Tools](#tools). |
| `allow_unprefixed_kinds` | boolean | `false` | See [Node kinds](#node-kinds). |
| `templates` | array | `[]` | [Templates](#templates): starter prompts a host may offer. Any runtime. |
| `triggers` | array | `[]` | [Triggers](#triggers): events a host can start workflows on. |
| `services` | array | `[]` | [Services](#services): server side services a collaboration server runs for workspaces. |

## Minimum graphrt version

`min_graphrt_version` names the oldest graphrt release the plugin works with,
for a plugin that uses something a release added: a manifest field, a value,
a protocol feature, or a behaviour it relies on (for example `effects`, which
0.7.0 understands). Leave it out when every graphrt that speaks
`protocol_version` 1 works.

```json
{ "name": "acme", "version": "2.1.0", "min_graphrt_version": "0.7.0", "runtime": "process", "command": "node" }
```

- The value is three numbers, `MAJOR.MINOR.PATCH`, compared number by number:
  `1.10.0` is newer than `1.2.0`. Ranges (`>=1.0`), a leading `v`, missing
  parts and pre-release suffixes are refused as invalid.
- A graphrt older than the value refuses the plugin when it loads or installs
  it, with both versions in the error:
  `plugin acme: needs graphrt 1.2.0 or newer, this is graphrt 1.0.0: upgrade
  graphrt to use it`. `graphrt plugin install` installs nothing, and
  `graphrt plugin list` shows the error next to the plugin while other plugins
  keep working.
- A pre-release of graphrt is older than its release: `1.2.0-rc.1` loads
  plugins that need `1.1.0`, not `1.2.0`.
- graphrt 0.6 and older do not know the field. Because unknown top level keys
  are errors, they refuse such a plugin too: 0.6.5 says the plugin uses
  `min_graphrt_version`, which it does not know, and was probably made for a
  newer graphrt.

The plugin catalog copies the field into the plugin's entry, next to
`min_app_version` (the oldest Graphrt Desktop), so apps can tell before a
download. `graphrt bundle build` raises a bundle's `requires.graphrt` to the
highest `min_graphrt_version` of the plugins it carries (`>=1.2.0`), so a host
too old for one of them refuses the whole bundle before it loads a plugin, and
refuses to build a bundle whose plugin has an invalid value (see
[bundles.md](bundles.md#requirements-and-compatibility)).

## Runtime fields

Runtime fields sit at the top level next to `runtime`. A field of another
runtime is an error when it is *present*: non-null for the optional strings,
non-empty for `args`, `env` and `headers`, `true` for `inherit_env`. (So
`"args": []` is accepted on an `http` plugin, `"args": ["x"]` is not.)

### `runtime: process`

A child process speaking newline-delimited JSON-RPC 2.0 over stdio, started on
first use and restarted after crashes.

| Field | Type | Default | Constraints |
| --- | --- | --- | --- |
| `command` | string | required | Not blank. A relative path with a separator (`./bin/plugin`, `bin/plugin`) is resolved against the plugin directory and must not be a symlink; a bare name (`python3`, `node`) is looked up in `PATH`; an absolute path (`/usr/bin/node`) is used as is. A relative path must not contain a `..` segment. |
| `args` | array of strings | `[]` | |
| `env` | object of strings | `{}` | Fixed environment variables. |
| `inherit_env` | boolean | `false` | `true` passes the whole host environment. Otherwise the process gets `PATH`, `HOME`, `LANG`, `TMPDIR` (and `SYSTEMROOT`, `USERPROFILE`, `APPDATA`, `TEMP`, `TMP`, `PATHEXT` on Windows) plus `permissions.env`. |
| `cwd` | string \| null | `null` | Working directory, a [relative path](#relative-paths) inside the plugin directory; default the plugin directory. |
| `environment` | object \| null | `null` | A Python the host provisions before starting the process, see [`environment`](#environment). `command` must then be `python` or `python3`. |

#### `environment`

A process plugin written in Python can declare the interpreter and packages it
needs instead of relying on a Python installed on the host. graphrt prepares
them with a pinned `uv` before the first start and caches them, so the plugin
runs in the distroless container image too (see
[plugins.md](plugins.md#python-environments)).

```json
{
  "runtime": "process",
  "command": "python",
  "args": ["-u", "plugin.py"],
  "environment": { "python": "3.12.8", "lockfile": "requirements.txt" }
}
```

| Field | Type | Default | Constraints |
| --- | --- | --- | --- |
| `python` | string | required | Exact CPython version `3.MINOR.PATCH`, 3.9 or newer. Ranges and partial versions are refused, so two hosts never pick different interpreters. |
| `lockfile` | string \| null | `null` | A path relative to the plugin directory, not a symlink. Unlike other manifest paths it may use `..` to reach the project around the plugin (`../../uv.lock`). No absolute paths, empty or `.` segments. A file named `uv.lock` is a uv lockfile (its `pyproject.toml` must sit beside it). Any other name is a requirements file in which every package is pinned with `==` and has at least one `--hash=sha256:...` (`uv pip compile --generate-hashes`), with no options other than `--hash`, no URLs and no paths. `null`: standard library only. |
| `python_path` | array of strings | `[]` | Directories put on `PYTHONPATH`, relative to the plugin directory like `lockfile` (`["../../src"]` for a src layout package of the project). A `PYTHONPATH` in `env` wins. |

`command` runs the environment's interpreter, with `args`, `env` and `cwd` as
for any process plugin. Hosts without the `plugin-env` feature (the slim
builds) refuse the field.

### `runtime: http`

A service receiving JSON-RPC over `POST`.

| Field | Type | Default | Constraints |
| --- | --- | --- | --- |
| `url` | string | required | Starts with `http://` or `https://`. Must be `https://` (or a loopback address: `localhost`, `127.0.0.0/8`, `::1`) when `bearer_token_env` is set or `permissions.secrets` is `true`. |
| `headers` | object of strings | `{}` | Extra request headers. |
| `bearer_token_env` | string \| null | `null` | Host environment variable holding a bearer token. Must also be listed in `permissions.env`. The plugin must be trusted (`--trust-plugin`) or it does not load. |

### `runtime: wasm`

A WebAssembly module run by a loader registered for `wasm` (the graphrt CLI
ships one; see [WebAssembly plugins](wasm-plugins.md)).

| Field | Type | Default | Constraints |
| --- | --- | --- | --- |
| `module` | string | required | A [relative path](#relative-paths). |

### `runtime: mcp`

No code: the plugin declares a remote [MCP](https://modelcontextprotocol.io) server
(an *MCP server preset*, e.g. an official Upwork, Notion or Linear server). A host
with an MCP client registers it as a tool provider named after the plugin when the
plugin is installed, and removes it (signing out) when the plugin is removed. The
tools come from the server, so `nodes` and `tools` must be empty. The graphrt
plugin host loads such a plugin but registers nothing for it. `runtime: mcp` and
[`templates`](#templates) need graphrt-plugin's `mcp-presets` feature (on by
default and in the CLI's default build); without it they are unknown fields.

| Field | Type | Default | Constraints |
| --- | --- | --- | --- |
| `mcp` | object | required | The server, below. |
| `mcp.url` | string | required | Streamable HTTP endpoint. `https://`, or `http://` to a loopback address. |
| `mcp.transport` | string | `streamable-http` | The only transport for now. |
| `mcp.auth` | string | `none` | `none`, `bearer` (a token from `mcp.bearer_token_env`) or `oauth` (the host signs the user in following the MCP authorization spec: discovery, PKCE, refresh). |
| `mcp.bearer_token_env` | string \| null | `null` | Only with `auth: bearer`; must also be listed in `permissions.env`. |
| `mcp.approval.default` | string | `ask` | What a host does with a tool no pattern matches: `ask` the user first, or `by_name` (the host's own name rule). |
| `mcp.approval.read_only` | array of strings | `[]` | Tools that only read and may run without asking: exact names or `prefix*` patterns (`[A-Za-z0-9_.-]`, one trailing `*`). A host should still ask for a matching tool whose name says it sends. |
| `mcp.approval.ask_first` | array of strings | `[]` | Tools that always ask first; wins over `read_only`. |
| `mcp.guide` | string \| null | `null` | A [relative](#relative-paths) `.md` file with guidance for an agent builder (how to use the tools safely); `{server}` stands for the server name. Hosts read at most 32 KiB. |

```json
{
  "name": "upwork",
  "version": "1.0.0",
  "runtime": "mcp",
  "permissions": { "network": true },
  "mcp": {
    "url": "https://mcp.upwork.com/mcp",
    "auth": "oauth",
    "approval": { "default": "ask", "read_only": ["find_*", "get_*", "list_*", "search_*"] },
    "guide": "guide.md"
  }
}
```

## Templates

`templates` are starter prompts a host may show (for example on its "new agent"
screen) while the plugin is installed. At most 20; unknown keys are errors.

| Field | Type | Constraints |
| --- | --- | --- |
| `id` | string | `[a-z0-9-]{1,64}`, unique in the plugin. |
| `title` | string | 1-120 characters. |
| `description` | string | 1-400 characters. |
| `prompt` | string | 1-4000 characters; the job description the host puts into its prompt box. No control characters except newlines. |

## `permissions`

Requests, granted by the operator (see the [security model](plugins.md#security-model)).
Unknown keys are errors.

| Field | Type | Default | Meaning |
| --- | --- | --- | --- |
| `network` | boolean | `false` | Process and HTTP plugins: informational, unless the plugin declares a sandbox (`domains`, `fs` or `exec`): then a process plugin has no network without `domains` or `network: true`. WebAssembly plugins: grants the `graphrt::http` import through graphrt's egress policy ([wasm-plugins.md](wasm-plugins.md#outbound-http)); without it a module importing `http` does not load. |
| `env` | array of strings | `[]` | Host environment variables passed to a process plugin. Lists `bearer_token_env` for HTTP plugins. |
| `secrets` | boolean | `false` | Plaintext secrets in node config, resume input and `tool.call` `context` (an `agent` node's `tool_context`). Granted only to trusted plugins; others receive `******`. |
| `secret_names` | array of strings | `[]` | Like `secrets`, but only the secrets with these names arrive in plaintext (`user_jwt` for `{{#start.user_jwt#}}`, and the keys of a tool call `context`). Others stay `******`. Names are `A-Za-z0-9_.-`. Not together with `secrets: true`. Resume input stays masked. Granted only to trusted plugins like `secrets`. |
| `domains` | array of strings | `[]` | Process plugins: the hosts the plugin may connect to, `host` (port 443), `host:port` or `*.suffix`. With a [sandbox](plugin-sandbox.md) TCP goes through a local proxy that only tunnels these hosts (HTTPS only). With bubblewrap installed the plugin runs in a network namespace and the proxy is its only way out, a boundary also against a hostile plugin. Without it the kernel limits connections by port, not by address, so the list is a guard for an honest plugin and `--plugin-sandbox enforce` refuses the plugin (unless `--plugin-sandbox-level guard`). With `network: true` the list wins. |
| `fs` | object | none | Process plugins: `read` and `write`, lists of folders or files (absolute, or relative to the plugin directory, no `..`). Enforced by the kernel through a [sandbox](plugin-sandbox.md), also against a hostile plugin. The plugin's own directory is always readable and a private scratch directory writable. |
| `exec` | boolean or array of strings | none | Process plugins: `false` no other program, a list of program names or absolute paths, or `true` any program. A guard rail, not a boundary: a [sandbox](plugin-sandbox.md) refuses `execve` of other programs, but a hostile plugin can still run a program it can read through the dynamic loader (what it starts stays confined). |
| `display` | boolean | `false` | Process plugins: may talk to the display server of the session graphrt runs in (the X11 socket `$DISPLAY` names, or the Wayland one), so a headed browser can open a window. Declares no sandbox by itself, it loosens one. Not a boundary on kernels without Landlock 9, and X11 clients can see every window of their server: see [Windows: `display`](plugin-sandbox.md#windows-display). |
| `files` | array of `read`, `write` | `[]` | File access of the plugin's nodes ([Files](plugins.md#files)). `read`: file values in a node's config arrive with their bytes (a read only copy for process plugins, inline base64 for HTTP and WebAssembly plugins), images after the host's image check. `write`: a node may return `{"$file_out": ...}` values, which the host keeps in its workspace and turns into file values. Builds without the `files` feature refuse the key. |

`domains`, `fs` and `exec` are what a [plugin sandbox](plugin-sandbox.md) uses:
a manifest that has any of them *declares* a sandbox. `fs` is enforced by the kernel. `domains` and `exec` keep an honest
plugin to what it declared and are **not** a security boundary against a hostile plugin. They need `runtime: process`
and a manifest with them cannot set `inherit_env`. Hosts that cannot enforce them
(macOS, Windows, a kernel without Landlock) warn that they are not enforced, and refuse the
plugin with `--plugin-sandbox enforce`. The slim builds (`serve,llm,plugins`) leave
the keys out and refuse such a manifest as having unknown fields. Manifests without them keep working.
graphrt 0.x before the sandbox refuses the keys, as it does any unknown key.

## `limits`

Unknown keys are errors. Omitted keys take their defaults.

| Field | Type | Default | Constraints |
| --- | --- | --- | --- |
| `timeout_ms` | integer | `60000` | At least 1. Per request; after 3 consecutive timeouts a process plugin is killed and restarted on the next request. |
| `max_concurrency` | integer | `16` | At least 1. Concurrent requests per plugin. |
| `max_message_bytes` | integer | `16777216` (16 MiB) | At least 1024. Largest protocol message; sent to the plugin in `initialize`. |
| `max_file_bytes` | integer | `33554432` (32 MiB) | 1 to 536870912 (512 MiB). Largest file sent to or returned by a node of the plugin ([Files](plugins.md#files)). |

## `checksums`

An object mapping a [relative path](#relative-paths) to the file's sha256 in
hex (compared case-insensitively, surrounding whitespace ignored). Every entry
is verified by `graphrt plugin install` and before every process start; a
pinned path must be a regular file, not a symlink or directory.

When `checksums` is not empty it must pin the entrypoint: the wasm `module`, or
a process `command` that is a path inside the plugin directory (a leading `./`
is ignored when matching). A bare `command` such as `python3` has no pinned
entrypoint; pin the scripts it runs yourself. Checksums detect corruption and
partial edits; they are not signatures.

## Nodes

Each `nodes[]` entry is a node descriptor, the same shape as
`graphrt nodes --json` prints. Unknown keys are errors.

| Field | Type | Default | Constraints |
| --- | --- | --- | --- |
| `kind` | string | required | Node `type` in workflows. Not empty, no whitespace, unique in the manifest; see [Node kinds](#node-kinds). |
| `title` | string | required | |
| `description` | string | `""` | |
| `category` | string | `"other"` | `io`, `logic`, `transform`, `model`, `knowledge`, `integration`, `human` or `other`. |
| `config_schema` | any JSON | `{}` | JSON Schema of the node's config (the node fields other than `id`, `type`, `title`, `parent` and `policy`). Builders render config forms from it; `graphrt nodes` publishes it. |
| `outputs` | array | `[]` | [Outputs](#outputs). |
| `dynamic_outputs` | boolean | `false` | Outputs depend on config. |
| `handles` | object | `{"kind": "single"}` | [Handles](#handles). |
| `container` | boolean | `false` | Must be `false`: plugins cannot provide container nodes. |
| `icon` | string \| null | `null` | Cosmetic hint such as `globe`. |
| `source` | string | `""` | Ignored: the host sets `plugin:<name>`. |

### Node kinds

Every kind must start with `<name>.` (for plugin `acme`: `acme.sentiment`).
With `allow_unprefixed_kinds: true`, a kind may also be a plain name without
any `.` (`slugify`); a kind containing `.` must still start with `<name>.`, so
a plugin can never claim another plugin's namespace. Plugin kinds never
replace built-in kinds or another plugin's kinds.

### Outputs

Unknown keys are errors.

| Field | Type | Default | Constraints |
| --- | --- | --- | --- |
| `name` | string | required | |
| `type` | string | required | `any`, `none`, `string`, `secret`, `number`, `integer`, `float`, `boolean`, `object`, `file`, `array[any]`, `array[string]`, `array[number]`, `array[boolean]`, `array[object]`, `array[file]`. Aliases: `text-input`, `paragraph`, `select` (string), `checkbox` (boolean), `json` (object), `array` (array[any]), `file-list` (array[file]). |
| `description` | string | `""` | |
| `streaming` | boolean | `false` | Streamed incrementally (`node.chunk` notifications). |

### Handles

How a node picks its outgoing edges, tagged by `kind` (unknown keys ignored):

| `kind` | Other fields | Meaning |
| --- | --- | --- |
| `single` | | Every edge uses the default `source` handle. |
| `fixed` | `handles`: array of strings, required | A fixed set of handle ids. |
| `dynamic` | `config_path`: string \| null | Handles come from config; `config_path` points builders at the config field listing them. |

## Tools

Each `tools[]` entry is offered to `tool` and `agent` nodes under provider
`<name>`. Unknown keys are ignored.

| Field | Type | Default | Constraints |
| --- | --- | --- | --- |
| `name` | string | required | Not blank, unique in the manifest. |
| `description` | string | required | Shown to models. |
| `parameters` | any JSON | required | JSON Schema of the arguments object. |
| `effects` | array of `read`, `write`, `send`, `pay` | `[]` | What a call does besides answering. Each value at most once. Never shown to models. |

`effects` tells hosts which calls a person should see first:

| Effect | For a tool that | Agent default |
| --- | --- | --- |
| `read` | reads data (a search, a lookup) | runs |
| `write` | changes data its service keeps (a record, a file, a setting) | runs; waits with `ask_before_effects: [write]` |
| `send` | sends something to people or the public (a message, an email, a post, a comment, a review reply) | waits for approval |
| `pay` | moves money (a payment, a refund, a payout, an order that charges) | waits for approval |

An `agent` node pauses before a call of a `send` or `pay` tool (pause kind
`tool_approval`, the same as `require_approval`), and the pause lists the
call's `effects`. The workflow lets such a tool run without a person by naming
it in the agent's `auto_approve` (`provider/name`, a tool name, or `*`); a
tool in both `auto_approve` and `require_approval` waits. A skill grant
without asking also lets it run. A `tool` node calls the tool the workflow
names, so it never waits. A tool without `effects` behaves as before.

```json
"tools": [
  { "name": "send_message", "description": "Send a Telegram message",
    "parameters": { "type": "object" }, "effects": ["send"] },
  { "name": "get_updates", "description": "Read new messages",
    "parameters": { "type": "object" }, "effects": ["read"] }
]
```

A plugin that lists its tools again in `initialize` (the SDKs do) can add
effects there, but the host keeps every effect the manifest declares, so the
manifest an operator reviewed stays the lower bound. Declare a tool's effects
in the manifest even when an SDK also sends them.

## Triggers

A trigger is an event source a host can start workflows on ("a file was added",
"a meeting was recorded"). It adds no protocol method: `watch` names one of the
plugin's own node kinds, which the host calls **outside any workflow run**, again
and again, while at least one workflow uses the trigger.

| Field | Type | Default | Constraints |
| --- | --- | --- | --- |
| `id` | string | required | `[a-z0-9_-]{1,64}`, unique in the manifest. Hosts show `<name>.<id>`. |
| `title` | string | required | Not blank, no control characters. E.g. `When a meeting is recorded`. |
| `description` | string | `""` | |
| `watch` | string | required | A node kind declared in `nodes`. |
| `config` | object | `{}` | Passed to every `watch` call. |
| `outputs` | array | `[]` | [Outputs](#outputs) describing each event's fields. |

Unknown keys are errors.

**The watch contract.** The host runs the `watch` node with `config` plus
`cursor`: the string the previous call returned, absent on the first call. The
node waits (long-polls) until something happens or its own time limit passes,
then completes with two outputs:

- `events`: a list of objects, possibly empty. Each object starts one run of
  every workflow that chose the trigger, as that run's inputs.
- `cursor`: a string the next call resumes from, so nothing is lost or repeated
  between calls (and across host restarts, when the host stores it).

Both may also sit under a `data` output (`data.events`, `data.cursor`), the
shape of every graphrt-plugins operation; hosts read either.

A failed call is retried by the host with a backoff. Keep each call shorter
than `limits.timeout_ms`; a few minutes is a good upper bound.

```json
{
  "nodes": [{ "kind": "file-watcher.wait_for_change", "title": "Wait for a change",
              "outputs": [{ "name": "events", "type": "array[object]" }, { "name": "cursor", "type": "string" }] }],
  "triggers": [{
    "id": "file_added", "title": "When a file is added", "watch": "file-watcher.wait_for_change",
    "config": { "path": "~/inbox", "timeout_seconds": 240 },
    "outputs": [{ "name": "path", "type": "string", "description": "Path of the new file" }]
  }]
}
```

The graphrt CLI does not run triggers itself; hosts such as graphrt Desktop do.

## Services

`services` are server side services a collaboration server
(`graphrt collab`, see [collab.md](collab.md#plugin-services)) runs for the
workspaces whose owners enable them. Like triggers they add no protocol: each
names one of the plugin's `tools`, which the server calls with
`{"event", "workspace", "project", "details", "at_ms"}` for each event the
service follows, and with `{"call", "workspace", "caller", "project"}` when a
member calls it. The plugin runs sandboxed like any other. Every host parses
`services`, only a collaboration server acts on it (other hosts load the
plugin's nodes and tools as usual). Unknown keys are errors.

| Field | Type | Default | Constraints |
| --- | --- | --- | --- |
| `id` | string | required | `[a-z0-9_-]{1,64}`, unique in the plugin. Shown as `<name>/<id>`. |
| `title` | string | required | Not blank, no control characters. |
| `description` | string | `""` | |
| `tool` | string | required | One of the plugin's `tools`. |
| `access` | string | `operator` | The lowest workspace role that may call it: `viewer`, `operator` or `owner`. Events reach it whoever caused them. |
| `events` | array of strings | `[]` | From `project.changed` (a few seconds after editing stops), `version.saved`, `member.joined`. |
| `secrets` | array of strings | `[]` | Workspace secrets it asks for, variable names. Needs `permissions.secrets: true`. An owner grants each one, and only plugins the server trusts receive them, as the tool call's secrets. |
| `reads_projects` | boolean | `false` | Whether project content goes along with events and calls. |

```yaml
name: collab-webhooks
runtime: process
command: node
args: [index.js]
permissions: { network: true, secrets: true }
tools:
  - { name: deliver, description: Post a workspace event to a webhook, parameters: { type: object } }
services:
  - id: webhook
    title: Send changes to a webhook
    tool: deliver
    access: owner
    events: [project.changed, version.saved, member.joined]
    secrets: [WEBHOOK_URL, WEBHOOK_SECRET]
```

## Relative paths

`module`, `checksums` keys and `cwd` are paths inside the
plugin directory: not blank, not absolute, and without a `..` segment (`/` and
`\` both separate segments).

## Validation rules

After parsing, a manifest is rejected when:

1. `name` is not `[a-z0-9_-]{1,64}`;
2. `protocol_version` is not the host's version (`1`), or `min_graphrt_version`
   is not `MAJOR.MINOR.PATCH` or is newer than the host;
3. `limits.max_concurrency` is 0, `limits.timeout_ms` is 0, or
   `limits.max_message_bytes` is below 1024;
4. a node `kind` is empty or contains whitespace or control characters, breaks the
   [prefix rule](#node-kinds), is a `container`, or is a duplicate;
5. a tool `name` is blank, contains control characters or is a duplicate;
6. a process `command` is blank or a relative path with a `..` segment, or
   its `cwd` is not a [relative path](#relative-paths), or it has an
   `environment` whose `python` is not an exact `3.MINOR.PATCH` (3.9 or newer),
   whose `lockfile` or `python_path` entries are not relative paths, or whose `command` is not `python`
   or `python3`; an http `url` is not `http(s)://`, or breaks
   the https / `permissions.env` rules for credentials; a wasm `module` is
   blank or not a [relative path](#relative-paths);
7. a `checksums` key is not a relative path, or a non-empty `checksums` does
   not pin the entrypoint;
8. a trigger `id` is not `[a-z0-9_-]{1,64}` or is a duplicate, its `title` is
   blank or has control characters, its `watch` is not one of the plugin's node
   kinds, or its `config` is not an object.

The JSON Schema encodes the per-field rules (types, unknown keys, runtime
fields, names, limits, paths, enums). Rules that relate several fields (the
`<name>.` prefix, uniqueness, the pinned entrypoint, https for credentials,
`bearer_token_env` in `permissions.env`, a trigger's `watch` among the node
kinds) are only checked by graphrt.

## Editor setup

JSON manifests cannot name their schema inline (unknown keys are errors), so
map it in the editor. VS Code `settings.json`:

```json
{
  "json.schemas": [
    {
      "fileMatch": ["graphrt-plugin.json"],
      "url": "https://raw.githubusercontent.com/Graphrt/graphrt/main/docs/schemas/plugin-manifest.schema.json"
    }
  ],
  "yaml.schemas": {
    "https://raw.githubusercontent.com/Graphrt/graphrt/main/docs/schemas/plugin-manifest.schema.json": ["graphrt-plugin.yaml", "graphrt-plugin.yml"]
  }
}
```

YAML manifests can instead start with a comment, which the parser ignores:
`# yaml-language-server: $schema=https://raw.githubusercontent.com/Graphrt/graphrt/main/docs/schemas/plugin-manifest.schema.json`.

## Compatibility policy

`protocol_version` is a single number covering the manifest format and the
JSON-RPC protocol together: a change to either is versioned by it. A host
loads only manifests whose `protocol_version` it speaks, and refuses a plugin
whose `initialize` reply reports a different version.

From graphrt 1.0 these rules are a guarantee: manifest format 1 is frozen and
stable (see [stability.md](stability.md)), and only the changes listed as not
breaking reach it in a minor release.

**Not breaking** (no `protocol_version` bump; ships in a graphrt minor release
and is listed in the changelog with the first version that understands it):

- a new optional field whose default keeps today's behaviour;
- a new accepted value of an existing field (a runtime, node category, value
  type or handles kind);
- relaxing a constraint, so that more manifests are accepted;
- new optional protocol methods, notifications or `features` the plugin may
  ignore.

Because unknown keys are errors, a manifest that *uses* a new field fails on
older hosts with a clear `unknown field` error. Plugin authors who need
older hosts should leave new fields out.

**Breaking** (requires `protocol_version` 2):

- removing or renaming a field, or changing its type or default;
- making an optional field required;
- tightening a constraint so that a manifest accepted today is rejected;
- changing what an existing field or protocol message means.

How a bump happens: the new version and its differences are documented here
and in a new schema file (`plugin-manifest-v2.schema.json`; this file then
stays frozen at version 1). The release that introduces version 2 is called
out under **Changed** in the changelog. A `protocol_version` bump keeps the
previous version supported for at least two minor releases (loaded next to the
new one, with a deprecation warning).

## Changes

| Format | graphrt | Changes |
| --- | --- | --- |
| 1 | 0.2.0 | First specified version. |
| 1 | 0.6.3 | `runtime: mcp` (MCP server presets) and `templates` (new optional field and value, not breaking). |
| 1 | 0.6.3 | Optional `triggers` (not breaking: a new optional field). |
| 1 | 0.6.3 | Optional `services` (not breaking: a new optional field). |
| 1 | 0.7.0 | Optional `min_graphrt_version` (not breaking: a new optional field). Hosts from 0.7.0 refuse a plugin that needs a newer graphrt, older hosts refuse the unknown field. |
| 1 | 0.7.0 | Optional `effects` on `tools[]` (not breaking: a new optional field; unknown keys of a tool were already ignored, so older hosts accept it). Hosts that understand it make agents ask before `send` and `pay` calls. |
| 1 | 0.9.0 | Optional `environment` on process plugins (not breaking: a new optional field). Hosts that understand it provision the Python and lockfile it names, older hosts and slim builds refuse the unknown field. `lockfile` above the plugin directory and `python_path` came in the same release. |
