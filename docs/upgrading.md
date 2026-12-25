# Upgrading to 1.0

This page lists what changes for you when you move from Graphrt 0.6 to 1.0:
the breaking changes, with what to do about each. It also lists the data
Graphrt keeps on disk, with its format version and how it moves to 1.0.

The breaking changes and the store version marks below already ship in 0.7.0,
0.8.0, 0.9.0, 0.10.0, 0.11.0, 0.12.0, 0.12.1, 0.13.0, 0.14.0, 0.15.0, 0.16.0, 0.17.0, 0.18.0, 1.0.0, 1.1.0, 2.0.0 and 2.1.1 (each heading names
the version), so moving to 2.2.0 applies them. Move to 2.2.0 (or at least 2.1.1), not an older
release: 2.1.1 fixes RUSTSEC-2026-0709 in the JavaScript engine of `code` steps (see
[SECURITY.md](../SECURITY.md#supported-versions)). 1.2.0 was tagged but never released; what it had is in 2.0.0.
Where this page says 0.6, it means 0.6.5 and older.

Workflow files, bundles and plugin manifests of 0.6 work in 1.0 unchanged,
apart from the behaviour changes below. What is stable from 1.0 on is in
[stability.md](stability.md), and which versions of the runtime, SDK, desktop
app and plugins work together is in [compatibility.md](compatibility.md).

## Checklist

1. Back up the data directories you use (see [Stores](#stores-and-their-formats)):
   the run store (`--store`), the gateway database, the memory and lesson
   stores.
2. Read the [breaking changes](#breaking-changes) and apply the ones that
   match your setup. Most setups need at most two: an API key for `serve`,
   and `auto_approve` for agents whose tools send messages or take payments.
3. Install 1.0 and start it on the same directories. Stores of 0.6 open in
   place and need no migration command.

## Breaking changes

### Bundles read none of the host's env until the host names it (0.6.5)

Since 0.6.5 a bundle (`.grt`) gets no environment variable of the host unless
the host lists it. A run that needs a variable it was not given fails with
`env_refused`.

| Where | What to do |
| --- | --- |
| `graphrt serve` and `graphrt run` | `--bundle-env NAME` (repeatable) or `GRAPHRT_BUNDLE_ENV`. A name that reads like a credential (model keys, cloud credentials, `GRAPHRT_*`) also needs `--bundle-env-allow-credential NAME` or `GRAPHRT_BUNDLE_ENV_CREDENTIALS` |
| Android and iOS (`loadBundle`) | `allowEnv(names)` on the workflow handle, and `allowCredential(names)` for a credential |
| `graphrt deploy --direct` | Nothing: a direct deploy names the secrets it sets (`--secret`) |

Workflow files of the host (`loadWorkflow`, `graphrt serve flows/`) are
unchanged. See [bundles.md](bundles.md) and [mobile.md](mobile.md).

### `graphrt serve` needs an API key on a network address (0.7.0)

`graphrt serve` without an API key refuses to start on an address other hosts
can reach (anything but loopback, a Unix socket or a named pipe). 0.6 printed
a warning and served the API open.

Do one of these:

- set `GRAPHRT_API_KEY` (or the variable `--api-key-env` names), and send it as
  `Authorization: Bearer <key>`,
- listen on `127.0.0.1` (the default `--addr`) and put a proxy in front,
- pass `--insecure-open` to serve the API open on purpose.

The container image listens on `0.0.0.0`, so a container needs the key (or
the flag) too. Graphrt Desktop's **Put it online** already sets a key.

### Client snapshots must carry their signature (0.7.0)

`POST /v1/runs/{id}/resume` with a `snapshot` in the body must also send the
`snapshot_signature` the server gave out with it, unchanged. The server puts
it in the paused response and in the `run_paused` event. An unsigned or
changed snapshot is `400`.

- Clients that resume from the stored snapshot (no `snapshot` in the body)
  need no change.
- Clients that keep the snapshot themselves store `snapshot_signature` next
  to it and send both back.
- `--allow-unsigned-snapshots` restores the 0.6 behaviour.

The signing key is derived from the API key, so replicas that share the key
and restarts keep accepting signatures. Changing the API key makes every
signature given out before invalid: resume those runs from the stored
snapshot, or finish them before you rotate the key.

### `--trust-gateway` without an API key serves only the gateway routes (0.7.0)

An agent behind a gateway (`graphrt serve --trust-gateway`) without an API key,
listening on an address other hosts can reach, answers `403` on every route
that needs the key. It still serves the signed `/internal/v1` routes the
gateway calls and the health checks. On loopback, a Unix socket or a named
pipe nothing changes.

If clients reached such an agent directly, give it `GRAPHRT_API_KEY` or send
them through the gateway.

### Tools that send or pay wait for approval (0.7.0)

A plugin manifest can say what each tool does (`effects`: `read`, `write`,
`send`, `pay`, see [plugin-manifest.md](plugin-manifest.md#tools)). An `agent`
node now asks for approval (pause kind `tool_approval`) before it calls a tool
that declares `send` or `pay`, even when the tool is not in
`require_approval`. Plugins of the catalog mark their messaging and payment
tools this way, so check the agents that use them.

To keep a tool running without a person, name it in `auto_approve`:

```yaml
- id: support
  type: agent
  tools: [telegram/send_message, stripe/create_payment_link]
  auto_approve: [telegram/send_message]
```

Tools without `effects` behave as in 0.6. See
[workflow-format.md](workflow-format.md) for the `agent` node.

### Rust: `ToolSpec` has a new field (0.7.0)

`graphrt_core::tool::ToolSpec` has a public field `effects`. Struct literals
need `effects: Vec::new()`, or build specs with
`ToolSpec::new(name, description, parameters)` and `with_effects`.

### Rust: `AgentConfig` has a new field (0.7.0)

`graphrt_llm::nodes::agent::AgentConfig` has a public field `auto_approve`
(the tools that run without approval although they send or pay). Struct
literals need `auto_approve: Vec::new()`. Configs read from a workflow need
no change.

### Rust: `CallError::Timeout` carries a diagnosis (0.7.0)

`graphrt_plugin::CallError::Timeout(ms)` is now `CallError::Timeout { ms,
diagnosis }`, where `diagnosis` is what a process plugin's transport saw when
the request ran out of time (`None` for other transports, or without the
`timeout-diagnosis` feature). Match it as `CallError::Timeout { ms, .. }`.
Custom `Transport` implementations need no change: the new
`timeout_diagnosis` method has a default.

### Env files must be private (0.8.0)

On Linux and macOS, `--env-file` (`run`, `serve`, `eval`, `kb`) and the
`env_file` of a project config (`graphrt.yaml`) refuse a file that users other
than its owner may read or change (any group or other permission bit, such as
mode 644). The error names the file and `chmod 600`, never a value.

| Where | What to do |
| --- | --- |
| Your own env files | `chmod 600 .env` |
| A file whose mode cannot change, such as a mounted container secret | `--allow-shared-env-file` or `GRAPHRT_ALLOW_SHARED_ENV_FILE=1` |

Windows is unchanged.

### Rust: `graphrt-llm` config and response structs have new fields (0.8.0)

Struct literals of these types need the new public fields. Configs read from a
workflow need no change.

| Type | New field | In a literal |
| --- | --- | --- |
| `graphrt_llm::nodes::common::ModelConfig` | `fallbacks` (models tried when the provider is down) | `fallbacks: Vec::new()` |
| `graphrt_llm::nodes::common::PromptMessage` | `file` (a prompt file the host did not read) | `file: None` |
| `graphrt_llm::nodes::grounding::GroundingConfig` | `check`, `numbers`, `on_fail` | `check: Default::default(), numbers: None, on_fail: Default::default()` |
| `graphrt_llm::ChatResponse` | `failover` (set when a fallback model answered) | `failover: None`, or `..Default::default()` |

### Rust: `RunRequest` of the plugin SDK has new fields (0.8.0)

`graphrt_plugin_sdk::RunRequest` has the public fields `workflow_dir` and
`run_dir` (the workflow's folder and the folder the run started in, `None`
when the host does not know). Struct literals, for example in plugin tests,
need `workflow_dir: None, run_dir: None`.

### Rust: grounding config, bundle report and plugin entries cannot be built with a literal (0.9.0)

These public structs gained fields in 0.9.0 and are now `#[non_exhaustive]`,
so later fields no longer break your code. Outside their crate they cannot be
built with a struct literal, `..Default::default()` included. Reading their
fields works as before.

| Type | New field | Instead of a literal |
| --- | --- | --- |
| `graphrt_llm::nodes::grounding::GroundingConfig` | `attribution` | Deserialize it from the `grounding` block of a workflow |
| `graphrt_llm::nodes::grounding::NumbersConfig` | none | `NumbersConfig::default()`, or deserialize it |
| `graphrt_bundle::CompatReport` | `provisioned_plugins` | `Bundle::check`, or `CompatReport::default()` and set the fields |
| `graphrt_bundle::PluginRef` | `environment` | Read it from the bundle manifest (the bundle builder writes it) |

Workflow files, bundles and their manifests need no change.

### Rust: `graphrt-cli` project, plugin options and catalog entries have new fields (0.10.0)

`plugin_env` in `graphrt.yaml` and per platform builds of catalog plugins
added public fields to four structs of the `graphrt-cli` library. Struct
literals of them need the new field, or `..Default::default()` (all four
implement `Default`). Workflow files, bundles,
project configs and the CLI need no change.

| Type | New field | In a literal |
| --- | --- | --- |
| `graphrt_cli::project::Project` | `plugin_env` | `plugin_env: Default::default()` |
| `graphrt_cli::args::PluginArgs` | `env` | `env: Default::default()` |
| `graphrt_cli::extensions::PluginOptions` | `env` | `env: Default::default()` |
| `graphrt_cli::plugin_catalog::index::CatalogEntry` | `platforms` | `platforms: None` |

### Rust: core, image, plugin and knowledge structs have new fields (0.11.0)

The run's cost in usage (`cost_micros`), reference images for
`image/generate`, file values for plugin nodes (`permissions.files`) and
datasets per user (`scope: user`) added public fields to nine structs. Struct
literals of them need the new field. Workflow files, bundles, plugin manifests, knowledge
configs and the CLI need no change.

| Type | New field | In a literal |
| --- | --- | --- |
| `graphrt_core::event::Usage` | `cost_micros` | `..Default::default()` |
| `graphrt_core::tool::ToolOutput` | `cost_micros` | `..Default::default()` |
| `graphrt_core::tool::ToolCallContext` | `remaining_cost_micros` | `..Default::default()` |
| `graphrt_image::GenerateRequest` | `images` | `images: Vec::new()`, or `..Default::default()` |
| `graphrt_plugin_sdk::RunRequest` | `output_dir` | `output_dir: None` |
| `graphrt_plugin::Permissions` (feature `files`) | `files` | `files: Vec::new()`, or `..Default::default()` |
| `graphrt_plugin::Limits` (feature `files`) | `max_file_bytes` | `..Default::default()` (32 MiB) |
| `graphrt_rag::DatasetConfig` | `scope` | `scope: DatasetScope::Shared`, or `..Default::default()` |
| `graphrt_rag::DatasetDetails` | `scope` | `scope: DatasetScope::Shared` |

### Rust: collaboration server config and run filter structs have new fields (0.12.0)

Sign in from web apps (`auth.web_clients`) and quotas per workspace
(`limits.by_workspace`) added public fields to two structs of
`graphrt-collab` (feature `server`), and runs listed for a verified user
token added one to `RunFilter` of `graphrt-core`. Struct literals of them
need the new field. Collaboration server config files, workflow files and the
CLI need no change.

| Type | New field | In a literal |
| --- | --- | --- |
| `graphrt_collab::server::config::AuthConfig` | `web_clients` | `web_clients: Vec::new()`, or `..Default::default()` |
| `graphrt_collab::server::config::Limits` | `by_workspace` | `by_workspace: BTreeMap::new()`, or `..Default::default()` |
| `graphrt_core::store::RunFilter` | `verified_user` | `verified_user: None`, or `..Default::default()` |

### Rust: `WebClientConfig` has a new field (0.12.1)

The invite page joins in the browser and can send people back to a web app,
so `graphrt_collab::server::config::WebClientConfig` (feature `server`) gained
`return_urls`. Struct literals of it need `return_urls: Vec::new()`. Config
files need no change: the field is optional there.

### Rust: `DeployRequest` of `graphrt-provider-aws` has new fields (0.13.0 and 0.14.0)

Direct deploys to Lambda hold named API keys and Secrets Manager references, so
`graphrt_provider_aws::direct::DeployRequest` gained `secret_refs` and
`secret_refs` and `signing_key_candidate` (0.13.0), and schedules of a function
added `schedules` and `scheduler_role_arn` (0.14.0). Struct literals of it need
`secret_refs: Vec::new()`, `signing_key_candidate` set to a random string,
`schedules: None` and `scheduler_role_arn: None`.

### Rust: `AgentConfig` cannot be built with a literal (2.0.0)

`graphrt_llm::nodes::agent::AgentConfig` is `#[non_exhaustive]`: new fields of
the `agent` node (2.0.0 adds `max_tool_calls`, `budget` and
`ask_before_effects`) no longer break code that builds it. Replace a struct
literal with `AgentConfig::new(model)`, which gives what a workflow with only
`model` gets, and set the public fields on it. Configs read from a workflow
need no change. This is the only reason 2.0.0 is a major release: workflow
files, bundles, plugin manifests and stores of 1.x work unchanged.

### `http-request` network errors have their own kinds (2.0.0)

A request that connects and gets no answer fails as `timeout_no_response`, and
the failures that were `connection` are now `dns`, `connection_refused` or
`connect_timeout` (`connection` stays for any other connect failure). An `on
error` branch that matched `connection`, or the text of these errors, must
match the new kinds.

### JavaScript `code` cannot catch an engine `InternalError` (2.1.1)

The JavaScript engine of `code` steps is rquickjs 0.15 from 2.1.1. An engine
`InternalError` can no longer be caught by JavaScript `code`: running out of
memory, a string grown too long (`s += s`) or `throw new InternalError(...)`
now fail the step (kind `out_of_memory`, or `code_error` with the message
without the `InternalError: ` prefix) instead of reaching a `catch`. The
`RangeError` of a stack overflow still reaches a `catch` (see
[security.md](security.md)). A too long `"x".repeat(n)` now throws
`RangeError: string too long` (was `invalid string length`).

Agents that are already deployed keep the old engine until they are deployed
again with 2.1.1.

## Stores and their formats

Every store Graphrt writes says which version of its format it holds. What
1.x guarantees for each, and how each is tested, is in
[disk-formats.md](disk-formats.md). A build
reads every version up to its own and refuses a newer one with a message that
names both, so an older build never rewrites data it does not understand. A
store of an older version is brought forward when it is opened.

| Store | Where | Format version in 1.0 | Where the version is kept | From 0.6 |
| --- | --- | --- | --- | --- |
| Run store, directory | `graphrt serve --store DIR` (`$GRAPHRT_STORE`) | 1 | `DIR/format` (a number) | Same layout. 0.6 wrote no `format` file, and 1.0 writes it when it opens the directory |
| Run store, S3 | `--store s3://bucket/prefix` | 1 | Not stored | Same layout as 0.6 |
| Gateway database | `store:` of `gateway.yaml` (SQLite) | 1 | SQLite `user_version` | Same tables. 0.6 left `user_version` at 0, and 1.0 sets it to 1 when it opens the database |
| Snapshots of paused runs | in the run store and the gateway database | 1 | `format` of each snapshot | Unchanged |
| Memory | `--memory-dir` (`$GRAPHRT_MEMORY_DIR`, `~/.graphrt/memory`) | 1 | `format` of each `agent.json`, `notes.json` and graph file | Unchanged |
| Lessons | `$GRAPHRT_LEARNING_DIR` (`~/.graphrt/learning`) | 1 | `schema` of each `lessons.json` | Unchanged |
| Skills | `graphrt skill --dir` (`$GRAPHRT_SKILLS_DIR`, `~/.graphrt/skills`) | 1 | `schema` of `index.json` | Unchanged |
| Knowledge base (SQLite vector store) | `path:` of a `sqlite` store in the knowledge config | 1 | `schema_version` row of `graphrt_meta` | Unchanged |
| Conversations | `DIR/conversations` of the run store | 1 | Follows the run store | Unchanged |
| Collaboration server data directory | `data_dir` of `graphrt collab` | 1 | `data_dir/format` (a number) | Not in 0.6. Servers up to 0.18 wrote no `format` file, and the next release writes it when it opens the directory |

### What happens on the first start of 1.0

- **Run store directory.** 1.0 reads the records, events and snapshots of 0.6
  as they are and writes `DIR/format` containing `1`. Paused runs of 0.6
  resume on 1.0 when the workflow is the same (the graph fingerprint is
  checked, as before).
- **Gateway database.** 1.0 opens the tables of 0.6 and sets `user_version`
  to 1. Backups made with the gateway's backup loop (`VACUUM INTO`) keep the
  version.
- **Memory, lessons, knowledge bases.** Their files already carry version 1,
  and 1.0 reads and writes them as 0.6 did.

Nothing is rewritten in bulk, so the first start takes as long as any other.

### Going back to 0.6

1.0 does not change the layout of any store, only adds the version marks, and
0.6 ignores them. A store that 1.0 used still opens in 0.6.5. Paused runs keep
working in both directions, but a client snapshot signed by 1.0 means nothing
to 0.6, and a 1.0 server refuses an unsigned snapshot from a 0.6 client.

### Later versions

When a later 1.x release changes a store, it raises that store's version,
migrates older versions forward when it opens them, and says so in the
changelog. A 1.0 build refuses a store of a higher version (`upgrade graphrt
to open it`) instead of reading it partly. Keep a backup before you try a new
release on production data, so you can go back to the version you came from.

The tests in `crates/*/tests/store_upgrade.rs` open stores written by the
released binaries of 0.6.5, 0.12.1 and 0.18.0 (`tests/fixtures/<version>`) on
every change, so a change that would break an upgrade from any of them fails
CI. `scripts/make-store-fixtures.sh <version>` writes those stores with a
release's own binaries.
