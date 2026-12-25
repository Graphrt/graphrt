# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). Until 1.0, minor
releases may contain breaking changes; they are called out under **Changed**.
Entries of the next release also wait in `changelog.d/` (one fragment per
change) until it is cut; `scripts/changelog.py preview` shows them together.

## [Unreleased]

## [2.2.0] - 2026-12-25

The operator of a collaboration server can now disable, enable and delete accounts on a running server, without a
file to edit or a restart. With the new `billing` section of the config, closing an account or deleting a team's
workspace also tells Graphrt billing, which stops that owner's API keys and deletes its stored provider keys. A
self hosted server without `billing` sends and stores nothing new. Nothing else changes from 2.1.1.

### Added

- `graphrt collab`: the operator disables, enables and deletes accounts on a running server
  (preview admin API `POST /v1/admin/accounts/{id}/disable|enable|delete` for a client with the
  new `access: close`, and `graphrt collab admin`). A dry run shows what would happen, and the
  account's email or name must match. Disabling ends every sign in (a refresh answers 401) and
  open sync session at once, refuses sign in through an identity provider, and refuses the open
  invites the account made. Deleting also leaves every workspace and revokes those invites, and
  is refused while it is the only owner of a workspace. Disabling an account made by an invite
  needs `final_for_invite_account` (`--final`), because it cannot sign in again after an enable.
- `graphrt collab`: with the new `billing` config (off unless `billing.url` is set, the token
  from `billing.token_env`), disabling or deleting an account and deleting a team's workspace tell
  Graphrt billing (`POST /v1/service/closures`), which revokes that owner's API keys and deletes
  its stored provider keys. Closures are kept in `data_dir/closures/` and sent again with a
  growing pause, also after a restart, until billing answers (`GET /v1/admin/closures` with
  counts, `POST /v1/admin/closures/retry`). `POST /v1/admin/closures` closes a team, or an owner
  removed before, at billing from the server. Failed and stuck closures are written to the log
  with the fixed word `collab_closure_stuck`.
- `graphrt collab`: while billing is configured an account deletes at most 20 workspaces a day.

## [2.1.1] - 2026-12-25

A security release: the JavaScript engine of `code` steps had memory bugs that ordinary JavaScript could reach,
a possible escape from the sandbox (RUSTSEC-2026-0709). Everybody who runs JavaScript `code` steps, through the CLI,
`graphrt serve`, the images, the crates or the mobile SDK, should update to 2.1.1. Code that caught engine errors
such as running out of memory with `try`/`catch` no longer can: the step fails instead. Agents that are already
deployed keep the old engine until they are deployed again with 2.1.1.

### Changed

- `graphrt-code`: with rquickjs 0.15 an engine `InternalError` can no longer
  be caught by JavaScript `code`: running out of memory, a string grown too
  long (`s += s`) or `throw new InternalError(...)` now fail the step (kind
  `out_of_memory`, or `code_error` with the message without the
  `InternalError: ` prefix) instead of reaching a `catch`. A too long
  `"x".repeat(n)` now throws `RangeError: string too long` (was `invalid
  string length`). Number, date and JSON formatting, regular expressions and
  async ordering are unchanged.

### Security

- `graphrt-code`: the JavaScript engine is rquickjs 0.15 (a quickjs-ng snapshot
  after 0.18.0), which fixes RUSTSEC-2026-0709: use after free and
  out-of-bounds bugs in the bundled QuickJS that untrusted `code` steps could
  reach, a possible escape from the sandbox. `graphrt-ffi` with `mobile-js`
  uses the same version. The time limit is checked between rounds of promise
  jobs, and a step that hit it fails with `timeout` even if its code handled
  the interrupt and returned a value afterwards.

## [2.1.0] - 2026-12-21

A deployed agent can now write with Graphrt Credit: a server that has a Graphrt Studio team's router token, the team
and the member builds the `graphrt` provider from its environment, so the team's wallet pays and the router records
who put the agent online. The token stays the host's: an agent cannot read it.

### Added

- Model providers: `GRAPHRT_ROUTER_URL`, `GRAPHRT_ROUTER_TOKEN`, `GRAPHRT_ROUTER_TEAM` and `GRAPHRT_ROUTER_ACTOR`
  make the `graphrt` provider (Graphrt Credit through the Graphrt router): the service token is the bearer, and the
  team and the member go in `x-graphrt-team` and `x-graphrt-actor`. Without `GRAPHRT_ROUTER_TEAM` nothing changes
  (the URL and token alone stay for `graphrt estimate`). `graphrt deploy capabilities` lists it under
  `model_providers`, and a direct deploy never names the four variables for the bundle, so an agent cannot read the
  team's token.

## [2.0.0] - 2026-12-20

An `agent` step can now keep itself small and ask before it changes data: `max_tool_calls` and a `budget` of its own
limit one step next to the run's, and `ask_before_effects: [write]` makes a tool that declares `write` wait for a
person like one that sends. Coding agents get the Graphrt skills from a plugin marketplace. It is a major release for
one change of the Rust API: `AgentConfig` of `graphrt-llm` can no longer be built with a struct literal (use
`AgentConfig::new`), so later fields of the `agent` node do not break it again. Workflow files, bundles, plugin
manifests and stores of 1.x work unchanged; an `on error` branch that matched the `http-request` kind `connection`
needs the new kinds (`docs/upgrading.md` lists both changes).

### Added

- `agent`: `ask_before_effects: [write]` makes a tool whose manifest declares `effects: write` (it changes a
  record, a file or a setting) wait for a person, like a `send` or `pay` tool does; `auto_approve` still lets
  a named one run. Without the field nothing changes.
- Plugin marketplace for coding agents: `claude plugin marketplace add Graphrt/graphrt` or
  `codex plugin marketplace add Graphrt/graphrt` installs the Graphrt skills (`skills/graphrt*`) without the
  install script.
- `agent`: `max_tool_calls` limits the tool calls of one run of the step over all its turns, and
  `budget: { max_total_tokens, max_cost_micros }` is the step's own token and cost limit next to the
  run's. When either is reached the step answers once more without tools and ends with
  `stopped_reason: max_tool_calls` or `budget`; it never fails for its own limits. Both are optional,
  so existing workflows run as before.

### Changed

- **Breaking** (`graphrt-llm`): `AgentConfig` is `#[non_exhaustive]`, so code outside the crate can no
  longer build it with a struct literal. Use `AgentConfig::new(model)`, which gives what a document
  with only `model` gets, and set the public fields afterwards. Nothing in graphrt builds it with a
  literal (it is read from the document). New fields of the `agent` node, like `max_tool_calls`,
  `budget` and `ask_before_effects`, then no longer break the API.
- `http-request`: a request that connects and then gets no answer fails with the error kind
  `timeout_no_response` and a clear message ("koneksi terbentuk tetapi situs tidak menjawab dalam N detik,
  kemungkinan situs memblokir alamat server ini") instead of "error sending request: client error
  (SendRequest): connection error: Connection timed out (os error 110)". The other network failures get
  their own kind and message as well: `dns`, `connection_refused` and `connect_timeout` (these three were
  `connection`; `connection` stays for any other connect failure), and `timeout` for a body that stops
  arriving. Every message keeps the original technical error after `Detail teknis:`. A workflow that
  matched the text of these errors, or `connection`, in an `on error` branch must match the new kinds.
- Agent plugin: the Graphrt icon (`assets/icon.png`) and privacy and terms links are in the plugin manifests, ready for the directory submissions.
- Agent plugin: now the self-contained folder `agent-plugin/` (a copy of `skills/graphrt*`, kept equal by `scripts/sync-agent-plugin.py --check` in CI), as the Claude and Codex directories take a plugin folder only. Install commands are unchanged.
- `graphrt collab`: a failed audit write logs `error: collab: collab_audit_write_failed (server)` or
  `(workspace <id>)`, a fixed marker to alarm on, in place of the plain warning. The hosted server can ship
  its log to CloudWatch (`deploy/collab/hosted/compose.awslogs.yaml`, only on a host set up for it).
- Plugin SDK (`graphrt-plugin` for TypeScript and Python): 1.0.0, with its own release.
  Merging a change of the version in `sdk/` publishes both packages to npm and PyPI
  (`sdk-publish.yml`), and no runtime release is involved.

## [1.2.0] - 2026-12-20

Tagged (`v1.2.0`) but never released: the `cargo semver-checks` job of the release found that the new fields of
`AgentConfig` break its struct literals, and stopped the release before anything was published. Everything it had is
in 2.0.0.

## [1.1.0] - 2026-12-18

An agent answers on Telegram from AWS Lambda: the deploy gives Telegram the function's address (a webhook), so nothing has
to keep running between messages. The collaboration server also gets an operator's admin API, a preview that is off unless
`admin.clients` names a client. Nothing that 1.0.0 promises changes.

### Added

- `graphrt collab`: an operator's admin API, **preview** and off by default. With `admin.clients` in
  `collab.yaml` (an id and `key_env`, the variable that holds the key) the server answers
  `GET /v1/admin/stats`, `/v1/admin/accounts`, `/v1/admin/workspaces` and `/v1/admin/workspaces/{ws}`:
  read only lists of every account and workspace for the people who run a hosted server. Requests are
  signed (HMAC SHA-256 over the time, the method, the path, who asks and why), never a bearer token,
  and every call is in the server's audit log. Without a listed client the routes do not exist (404).
  An app that embeds the server passes the keys with the new `Server::open_with_admin_keys`.
- Deploy: `--channel telegram` runs on AWS Lambda by webhook. Give `--secret TELEGRAM_BOT_TOKEN` and
  `--secret TELEGRAM_WEBHOOK_SECRET`; the deploy calls Telegram's `setWebhook` with the function URL and the
  secret once the function is up (`telegram_webhook` in the result line), and `graphrt deploy remove` takes
  the webhook away when it still points at that function. Without the webhook secret (long polling) Lambda
  still refuses Telegram. `deploy capabilities` lists `telegram` for `lambda` and `telegram-polling` as refused.

## [1.0.0] - 2026-12-17

Graphrt 1.0. From this release the stable surfaces follow semantic versioning: the
workflow, bundle and plugin manifest formats, the documented CLI commands, the HTTP
API of `graphrt serve`, the gateway and direct deploys, the formats on disk and five
Rust crates change only in a backward compatible way until 2.0
([docs/stability.md](docs/stability.md) lists them, and what stays preview). It is
1.0.0-rc.0 plus the fixes below, so the section of 1.0.0-rc.0 lists what is new since
0.18.0. Coming from 0.x, read [docs/upgrading.md](docs/upgrading.md): stores written
by 0.6.5 and later open as they are.

### Fixed

- Docs: `SECURITY.md` names 1.0.x and 0.18.x as the supported lines (it still said 0.12.x), and it
  and `ROADMAP.md` list the stable and preview surfaces as `docs/stability.md` does. The WebAssembly
  guest SDK page says the crate is on crates.io (`graphrt-wasm-guest = "0.1"`).
- Release: the `cargo semver-checks` job checks 1.0.0 and its candidates as a minor release. A change
  from 0.x to 1.0.0 is a major one for the tool, which then ran none of its checks.

## [1.0.0-rc.0] - 2026-12-16

The first release candidate of 1.0. It exists to run the release from start to
end (binaries, images, crates.io, npm, Maven Central, the Swift package and the
hosted collaboration server) and to be tried before 1.0.0, so it is a pre-release:
installers and floating tags keep pointing at 0.18.0 until you name this version.
Since 0.18.0 it freezes more of what 1.0 promises: every error of `graphrt serve`
and of the collaboration server is JSON, the formats on disk, the collaboration
server's API, the gateway's HA mode and metrics and direct deploys are stable, and
tests lock each of them. A candidate is older than its release, so it refuses a
plugin that needs graphrt `1.0.0`.

### Added

- `code` node: `code: {file: ../merge.js}` reads the source from a file
  relative to the workflow, like `prompt_template[].file`. It is read when the
  workflow is loaded, so `graphrt validate` reports a missing or empty file,
  the fingerprint of a paused run covers the source and `graphrt bundle build`
  carries it.
- `graphrt collab`: the data directory has a `format` file (1). A server of
  0.18 and older wrote none, and the directory still opens: the file is written
  the first time. A directory of a newer format is refused and left untouched.
- Collaboration server: the HTTP API has an OpenAPI file
  (`docs/schemas/collab-v1.openapi.json`) and a test that calls every route on a
  real server and checks each status and body against it. It is stable from 1.0,
  with the sync protocol `graphrt-collab.v1` and the data directory. The invite
  page, the sign in with an identity provider and the plugin services stay
  preview.
- Release: after the new image is deployed to collab.graphrt.com, the release
  runs the smoke test of the live server (`deploy/collab/hosted/smoke.sh`) and
  puts the previous image back when it fails. The smoke test deletes the
  workspaces it makes.
- `graphrt gateway`: `docs/schemas/gateway-metrics.txt` lists every metric of
  `/metrics` with its type and label names, and the `metrics_contract` test
  fails when a metric is removed, renamed, retyped or added without a line
  there and in `docs/gateway.md` (which now names `lost_executions_total` too).
- Release candidates (`v1.0.0-rc.0`): the release workflow publishes one as a GitHub pre-release
  that never becomes "Latest", and leaves the image tags `latest`, `gateway`, `collab`, `python`
  and `<major.minor>`, the Homebrew formula and the npm dist-tag `latest` on the last full
  release. Its release notes name the version in every install command.
- Stability: the formats on disk (run store, gateway store, snapshots, memory,
  lessons, skills) and the WebAssembly plugin ABI version 1 are stable from
  1.0, and every crate that is not public says why it is Internal
  (`scripts/check-crate-readmes.py` checks the banners in CI).
- `graphrt-wasm-guest`, the Rust guest SDK for WebAssembly plugins, is published to
  crates.io by the release workflow whenever its `version` (in
  `sdk/wasm/rust/graphrt-wasm-guest/Cargo.toml`, its own number) is not there yet. CI
  checks that the package builds as crates.io would build it.

### Changed

- Collaboration server: every error is the JSON `{"error": {"code",
  "message"}}`. Until now an unknown route, a wrong method, a body or query the
  server could not read and a WebSocket route called without an upgrade
  answered with plain text or an empty body. A version number in the path that
  is not a number is `404` (it was `400` in plain text).
- Formats on disk: [disk-formats.md](docs/disk-formats.md) lists the stores
  (run store, gateway store, snapshots, memory, lessons, skills) with their
  format versions and what 1.x guarantees. The skill store and the collaboration
  server's data directory are now covered by upgrade tests with stores written
  by the released 0.6.5, 0.12.1 and 0.18.0 binaries
  (`scripts/make-store-fixtures.sh`).
- Release: the Android SDK upload to Maven Central is `AUTOMATIC` (it was `USER_MANAGED`): Central
  publishes a validated bundle by itself and the job waits for `PUBLISHED`. The workflow
  `maven-publish.yml` publishes deployments that still wait as `VALIDATED` in the Central Portal.
- `graphrt serve`: every error answer (400 and above) is JSON with one envelope,
  `{"error", "type", "status"}`, also the ones that were plain text or empty: a body
  that is not JSON (`400`), a missing JSON content type (`415`), a field of the wrong
  type (`422`), an unknown path (`404`), a wrong method (`405`) and a body over the
  limit (`413`). `error` is unchanged and `type` and `status` are added, so clients
  that read the status code or `error` keep working. `/healthz` and `/readyz` keep
  their plain words. The cargo feature `json-errors` (default builds, not the slim ones) turns it on. See [serving.md](docs/serving.md#errors).
- Stability: gateway active/passive (HA), the Prometheus metric names of the
  gateway and direct deploys to Fly, Cloud Run and Lambda (`graphrt deploy
  --direct` and its JSON Lines) are now listed as stable for 1.0, after runs
  with real failures (`kill -9`, `SIGSTOP` and `SIGTERM` of the active under
  load, no lost or repeated run) and on real accounts of all three clouds. The
  metric names, types and labels are in `docs/schemas/gateway-metrics.txt` and a
  test compares them with `/metrics`. `--schedule`, `--channel`, `--push`,
  Python plugins and large bundles of direct deploys, and the Azure Container
  Apps provider, stay preview. `docs/compatibility.md` lists the same surfaces
  as `docs/stability.md`.
- Stable from now on, with the guarantees of [stability.md](docs/stability.md):
  the knowledge base routes (without `/v1/knowledge/sources`), `/v1/files*`,
  `/v1/conversations*`, `/v1/devices*`, `/v1/approvals*`, `GET /v1/hooks`,
  `POST /v1/hooks/{hook}`, `GET /v1/nodes`, `POST /v1/validate`, `/v1/memory/*`,
  `/v1/me/memory/*`, `/v1/skills*` and `/v1/learning/*` of `graphrt serve`, and the
  commands `eval`, `nodes`, `schema`, `inspect`, `plugin` (`list`, `install`,
  `search`, `remove`, `info`, `run`, `check`, `new`), `skill`, `learn`, `memory`
  and `kb`. `docs/schemas/serve-v1.openapi.json` lists the routes, and the tests
  `serve_openapi`, `serve_stable_routes` and `cli_docs` lock them. Channels, the
  console, the monitoring and chat pages, Web Push, knowledge sources and the
  other commands stay preview.

### Fixed

- Bundles and a pre-release of graphrt (`1.0.0-rc.0`): `graphrt bundle build` wrote `>=1.0` as the
  runtime a bundle needs, which the pre-release itself is older than, so it refused every bundle
  it built. A pre-release now writes its whole version (`>=1.0.0-rc.0`), and a pre-release runtime
  is compared in version order: it runs a bundle of an older release and refuses one that needs
  its own release.
- `docs/cli.md`: sections for `graphrt inspect`, `graphrt kb` and `graphrt memory`,
  and the flags that were missing for `eval`, `nodes`, `schema`, `plugin install`,
  `plugin search`, `skill draft`, `learn feedback` and `memory audit`.
  `docs/skills.md` says what `grants` look like (`{tool, mode}`).
- Cost and token budgets with model calls in parallel: each call holds what it
  may cost while it runs, and a call that does not fit in what the calls in
  flight leave waits for them instead of being made, so a parallel `iteration`
  passes `--max-cost-per-run` by at most one call (it passed it by every call
  in flight). The run's first call runs alone until its real cost is known,
  and an image now counts as about 1 000 tokens in the estimate before a call.
  Cargo feature `parallel-budget`, in the default builds and left out of the
  slim ones.
- When the budget stops a run, the items an `iteration` finished are reported
  in an `iteration_partial` progress event and printed with the failure
  (`partial` in `graphrt run -o json`) instead of being lost (also feature
  `parallel-budget`).
- `graphrt deploy` of a single workflow file reads its prompt files
  (`prompt_template[].file`) and code files into the document it sends: the
  server has no folder to read them from.
- `graphrt deploy --target fly --direct`: a deploy on Fly's Free plan frees the
  oldest standby version again when the organization is at its 3 Machines.
  Fly now words that refusal `The Free plan is limited to 3 Machines`, which
  graphrt did not recognise, so the fourth version failed with `fly_api`.
  After `--drop-store` the result reports no store, also when Fly still lists the
  deleted volume for a moment.
- `graphrt kb ingest`: ingesting a file again now replaces its earlier version,
  as `POST /v1/knowledge/datasets/{dataset}/documents` does. Before, without
  `--replace` the chunks the new text no longer has stayed in the dataset and a
  search returned both the old and the new wording. `--keep-old` keeps the
  earlier chunks, `--replace` is still accepted. `graphrt kb query` with an
  unknown dataset now exits with 2, like `ingest`.
- `docs/mobile.md`: says what Maven Central has (`com.graphrt:graphrt-android` up to 0.8.0,
  later versions wait for **Publish** in the Central Portal) instead of "not published".
- WebAssembly guest SDK (`sdk/wasm/rust/graphrt-wasm-guest`): the crate did not
  compile since 0.7.0, because the tool effects change gave a field to a struct
  that has none. `ToolSpec` has `effects` now, `Manifest::tool_with_effects`
  declares them, and CI builds the example and runs it in the host.

## [0.18.0] - 2026-12-14

A release for the gateway and plugins: the gateway and its local, Kubernetes, Cloud Run, ECS Fargate, Lambda and Fly providers are now listed as stable for 1.0 after runs on real accounts, and the bugs those runs found are fixed (drained runs continue, Cloud Run retirement drops the tag). A new `assert` node stops a run with your message, `iteration` gets `max_failed_ratio`, Anthropic models take native structured output and `effort`, and sandboxed plugins can open windows with `permissions.display`. A minor, since features went in and `vision` now fails on a selector that holds no file.

### Added

- Anthropic: an `llm` node's structured output schema is sent as native
  structured output (`output_config.format`) to the Claude models that take it
  (Fable, Mythos, Opus 4.5+, Sonnet 4.6+, Haiku 4.5+, generation 5), adapted to
  the API's schema rules; older models and schemas the API refuses get the
  schema in the system prompt as before, with a warning saying why.
- `completion_params.effort` (`ChatRequest::effort`) is a first-class
  parameter: Anthropic sends it as `output_config.effort` (`low` to `max`,
  checked before the call), OpenAI as `reasoning_effort`; Gemini and Bedrock
  refuse it, and their fallbacks get the request without it.
- New `assert` node: a gate with checks (an expression each, `that`) that must
  be true. When one is not, the run stops with the message you wrote and the
  value the check saw (error kind `assertion_failed`, `graphrt run` exits with
  a code other than 0). When they hold, `results` and `notes` say what was
  verified. In the default CLI and with the `assert` feature of
  `graphrt-core`, left out of the slim builds.
- `graphrt eval`: `transform` paths support `length`, the number of items of
  an array (`outputs.rows.length`), as workflow selectors do. The error for an
  unsupported path names `["key"]` access (`outputs.rows[0]["Auto ID"]`).
- `graphrt gateway`: `GRAPHRT_GATEWAY_VERSION_RETENTION_SECS` shortens the 7 days a
  superseded version keeps its pool and retires it every minute, to test
  retirement on a real platform.
- `image/info` returns a photo's capture time, orientation and compass heading
  with `metadata: true`, as a separate output read before the metadata is
  stripped, and its GPS position with `gps: true` only when the host allows it
  (`--image-gps`). `graphrt_image::read_metadata` reads the same fields from
  Rust. The EXIF reader has no dependency.
- `iteration`: `max_failed_ratio` (0 to 1) fails the node with error type
  `failed_ratio_exceeded` once the share of failed items is above it, so a
  `continue-on-error` iteration whose items all fail no longer succeeds. It
  stops as soon as the limit is out of reach and cancels the items still
  running.
- Plugin manifests: `permissions.exec` takes folders as `permissions.fs` has them (`${NAME}`,
  `${NAME}/sub`, a path inside the plugin folder) and a `*` for part of one folder name
  (`${NAME}/chromium*-*`), so a browser in a versioned folder (`chromium-1255`) can be named.
  A variable that is not set, or a pattern that matches nothing, grants nothing.
- `graphrt plugin list` warns when a plugin with `display` can reach the abstract Unix sockets
  of the machine (no network namespace: `network: true`, no bubblewrap or the guard level).
- Plugin manifests: `permissions.display: true` lets a sandboxed process plugin
  talk to the display server of the session graphrt runs in (the X11 socket
  `$DISPLAY` names, its authority file, or the Wayland socket), so a headed
  browser can open its window. With bubblewrap the plugin also gets a `/proc`
  of its own (the programs it starts can read their own entry) and no host
  abstract sockets. On kernels without Landlock 9 it is a guard, `--plugin-sandbox
  enforce` refuses it unless `--plugin-sandbox-level guard`, and `plugin list`
  says what it costs. A version that adds `display` asks for approval like any new
  permission. See `docs/plugin-sandbox.md#windows-display`.
- `graphrt run --file PATH` (repeatable) attaches local files to the run as
  `sys.files`, typed from their content, for `vision` and
  `document-extractor`. The run reads those files and no other path through
  them, and the file values carry no local path.

### Changed

- Docs: the gateway on Cloud Run, ECS Fargate, Lambda and Fly ran again on real
  accounts with graphrt 0.17.0 (deploy, runs with a real model, idle release,
  versions). Each provider page records the measurements and lists what is still
  not measured. Azure Container Apps has not run on a real account yet.
- Stability: the gateway (client API, `gateway.yaml`, `graphrt deploy --target`,
  the `/internal/v1` protocol) and its local, Kubernetes, Cloud Run, ECS
  Fargate, Lambda and Fly providers are listed as stable for 1.0, after runs on
  real accounts with 50 or more samples, drain with an active run, retirement,
  long streams and platform timeouts. Azure Container Apps, active/passive HA
  and direct deploys stay preview. `docs/stability.md` says what is covered.
- `graphrt plugin install` of a marketplace plugin that only has pre-releases
  now says `has no stable version in the marketplace, only the pre-release X`
  and names `--channel beta` and `name@X`, and `graphrt plugin search` notes the
  names it did not list for that reason.
- Model nodes with `vision.enabled: true`: a selector that holds a value which
  is not a file (text, a number, JSON that only looks like a file value) fails
  the node with `invalid_input` instead of being ignored. Breaking for a
  workflow that pointed `vision` at such a value: it ran without an image
  before. A selector with no image at all calls the model as before and emits
  a `warning` progress event (`code: vision_no_images`), which `graphrt run`
  prints to stderr.

### Fixed

- Cloud Run: retiring an old version drops its traffic tag. The update mask was
  glued to another query parameter, so Cloud Run ignored it and the gateway
  logged a retirement that had not happened. Found on a real project.
- `graphrt deploy` to a remote target (Cloud Run, ECS, Lambda, Container Apps,
  Kubernetes) sets `GRAPHRT_DEPLOYMENT` and `GRAPHRT_DEPLOYMENT_VERSION` for the
  agents, as the Fly driver always did. Before, an agent started with
  `--trust-gateway` and without `--deployment` in the container command exited
  with status 2. A value given with `--env` still wins.
- `graphrt gateway`: the `answer` of a run record no longer repeats the text of an
  answer node that ran again after a drain or a preemption. The text an
  interrupted execution had streamed for nodes it did not finish is dropped when the
  next execution starts. Found on ECS Fargate and Fly.
- `graphrt gateway`: a run drained by SIGTERM (the agent pauses it at a node
  boundary with the reason `drained`) is re-dispatched to another replica. It
  stayed `paused` for good before, because only `external` and
  `gateway_disconnected` pauses were continued. Found on ECS Fargate and Fly.
- `http-request`: a binary response is no longer refused past 1 MiB
  (`response_too_large ... inline file limit`). Its size is limited by
  `max_response_bytes` (at most the host's limit, 10 MiB by default), like
  text. Past 1 MiB, a run with `--workspace` writes the file under `outputs/`
  and passes it on by reference instead of as a `data:` URL; without a
  workspace it stays inline. A workspace that refuses the file fails the node
  with `file_store`.
- `iteration`: a run no longer hides why items failed in `continue-on-error`
  and `remove-abnormal-output` mode. Each entry of the `errors` output now
  carries the item's `error_type` next to `index` and `error`, and
  `graphrt run -o json` lists the failures of a run that succeeded under
  `errors` (`node_id`, `frame`, `error_type`, `error`, `handled`); `-o text`
  prints them as warnings.
- Files: a HEIC, HEIF or AVIF file is recognised as an image from its first
  bytes (`image/heic`, `image/heif`, `image/avif`) in every build, so a phone
  photo uploaded to the workspace (`PUT /v1/files/content`) is recorded as an
  image instead of `application/octet-stream`. A build with `image-heic` sends
  it to the model as a JPEG; any other build fails the vision node with a
  message that says to convert it, instead of calling the model without the
  photo.

## [0.17.0] - 2026-12-12

A release for personal data and plugin permissions: `pii_guard` now covers the `agent`, `question-classifier` and `parameter-extractor` nodes, a plugin changed after its install to ask for more permissions is not loaded until approved, and permissions are approved line by line. `graphrt eval` tests files a run writes, `graphrt savings --apply` writes the cheaper models into the workflow file, and `graphrt heal --max-cost-idr` limits a healing in rupiah. A minor, since features went in and `pii_guard: block` changes behavior for those nodes.

### Added

- `graphrt eval`: `file: PATH` on any assertion tests a file the workflow writes (a CSV, a
  report, a JSON summary) instead of its output. The path is relative to the eval file and may
  use test variables. A missing file, or one last changed before the run started, fails the
  assertion, a `not-` one too.
- `graphrt savings --yes --apply` writes each `switch` of the advice into the workflow file: the
  node's model becomes the cheaper one. Only those words change (comments and the other nodes
  stay), and each change is checked by reading the file again, or nothing is written.
- `graphrt heal --max-cost-idr RP`: the most a healing may spend on the proposing model, in
  rupiah at the graphrt-router's price, turned into a token budget before any call.
- `graphrt serve --channel`: on Telegram, a reply to the question message of an
  approval answers that request with no code, as on WhatsApp and Slack.

### Changed

- `pii_guard` now also guards the `agent`, `question-classifier` and
  `parameter-extractor` nodes, and the `pii_guard` of the document is their
  default too (it reached only `llm` nodes, so those three sent personal data
  unchecked). An agent is checked before every turn, the results of its tools
  included. **Changes behavior:** a document with `pii_guard: block` at its top
  now stops such a node with `pii_detected` when its model input holds personal
  data. Set `pii_guard: off` on a node to leave it out.

### Fixed

- `graphrt serve --channel`: an approver is shown the next request when the one
  on their screen ends outside the chat. A request answered in the approvals
  inbox, or stopped when its time ran out, stayed first in the approver's list
  for runs that were not started from a chat, so the requests behind it were
  never shown and a typed answer could reach one the approver had not seen.
- `pii_guard`: a number is a card only when a card network can have issued it (first digit 2
  to 6, 13 digits only for Visa, 14 and 15 only for Diners and American Express). Order numbers
  of 16 to 18 digits that start with 1 and Indonesian mobile numbers written `628...` no longer
  count as card numbers when they pass the Luhn check (one in ten does), so a table of orders is
  not stopped, and such a phone number is reported as a phone.

### Security

- `graphrt plugin install`: `--approve-permissions="<line>"` (repeatable) approves only the
  lines it names, as the refusal prints them, and an update that adds any other line still
  stops. `--approve-permissions` alone approves every line as before.
- An installed plugin whose folder was changed outside `graphrt plugin install` (copied over,
  pulled, installed by another program) to ask for more permissions than were approved is not
  loaded, and `graphrt plugin list` says what it adds. `graphrt plugin approve NAME [LINE]...`
  approves it.

## [0.16.0] - 2026-12-10

Gemini on Vertex AI: with `GOOGLE_GENAI_USE_VERTEXAI=true` the `gemini` provider, the Gemini image model and a new `vertex` embedder call Vertex AI in a Google Cloud project, signed in with Google credentials instead of an API key, so Gemini usage is billed to a Google Cloud billing account. Workflows do not change, and a Gemini API key keeps working without the switch. A minor, since a feature went in.

### Added

- Gemini on Vertex AI: with `GOOGLE_GENAI_USE_VERTEXAI=true` and `GOOGLE_CLOUD_PROJECT` (`GOOGLE_CLOUD_LOCATION`,
  default `global`), the `gemini` provider of `graphrt run` and `graphrt serve` and `--image-model gemini/...` call
  Vertex AI in that Google Cloud project, signed in with Google credentials (an access token in
  `GOOGLE_OAUTH_ACCESS_TOKEN`, `GOOGLE_APPLICATION_CREDENTIALS`, `gcloud auth application-default login`, or the
  metadata server) instead of an API key. Workflows do not change: the provider and the model names stay the same. A
  knowledge config embeds through Vertex AI with an embedder of `type: vertex` (`graphrt_rag::VertexEmbedder`), and
  `graphrt_image::GeminiImages::vertex` is the image generator for other hosts. See docs/providers.md.

### Changed

- Release binaries, the Homebrew formula and the container image report opt-in telemetry to
  `https://telemetry.graphrt.com/v1/report`. The former address
  (`graphrt-telemetry.bimapangestu280.workers.dev`) of releases 0.3.2 to 0.14.0 is switched off: those releases
  send nothing any more, without an error, until they are upgraded or `GRAPHRT_TELEMETRY_URL` is set at run time.

## [0.15.0] - 2026-12-10

A fix for `graphrt deploy remove` on AWS Lambda, which looked for the schedules of a function in the default schedule group of the account (other people's) and failed, plus the `delay` node, feature groups `slim` and `full` for `graphrt-cli`, managed workspaces of the collab server, and the plugin catalog moved to its own crate.

### Added

- `graphrt-cli` has two feature groups, `slim` (`serve`, `llm`, `plugins`: the smallest agent, the base of the size
  budgets) and `full` (the defaults plus `eval`, `online-eval`, `skills`, `learning`, `console`, `record` and `heal`:
  what the release binaries ship). A group builds exactly what listing its members builds, no feature changed its
  name or meaning, and the release workflow, the budgets and the chatbot image now name the group. The README of the
  crate lists the features.
- `graphrt collab serve`: a web app (`auth.web_clients`) can delete the
  workspaces it manages with no person signed in, for an app that removes a
  team (`DELETE /v1/managed/workspaces/{ws}` with the client's id and secret as
  `Authorization: Basic`). A client deletes only a workspace an owner put under
  it (`PUT /v1/workspaces/{ws}/manager`, taken back with `DELETE`) or one named
  in its `adopted_workspaces` in the config, never another one. `managed_by`
  in a workspace's details names the client.
- `delay` node: waits before the run goes on, a fixed number of `seconds` or a
  new random pick between `min_seconds` and `max_seconds` each time it runs
  (a pause between the messages of a loop). Each value is a number up to a day
  or a template, so a run input can set it. Outputs `waited_ms` and
  `waited_seconds`. Cargo feature `delay` of `graphrt-core`, in the default
  CLI; the slim builds leave it out.

### Changed

- The reading of a plugin catalog moved from `graphrt-cli` to the crates others use: `graphrt_plugin::catalog`
  (features `catalog-index` for the index format and plugin specs, `catalog` for the download with a size cap, the
  tar.gz extraction that refuses unsafe entries and the freshness of an index) and
  `graphrt_plugin::uv_environments::UvEnvironments` (feature `uv-environments`, the provider of Python environments
  built on a pinned `uv`). `graphrt_util::terminal_text` holds the text cleaning they print through. The paths
  `graphrt_cli::plugin_catalog::{index, fetch, archive, freshness}`, `graphrt_cli::plugin_env` and
  `graphrt_cli::terminal_text` still work, as re-exports, and the behaviour of the `graphrt` binary is the same.

### Fixed

- `graphrt deploy remove` (and a deploy that changes `--schedule`s) on Lambda listed the schedules with the parameter
  `GroupName`, which Scheduler ignores, so it counted the schedules of the default group (other people's) as the
  function's and tried to delete them, and every delete failed for lack of a client token. The list now names
  `ScheduleGroup`, a group that does not exist lists nothing, and deletes of a schedule or a group carry a client token
  (found on real AWS: the default group of an account with other schedules).

## [0.14.0] - 2026-12-09

A Lambda agent can run on a schedule with nothing running between fires, and the nth business day of the month works in cron schedules. `graphrt deploy add-api-key --json` now prints the new key (0.13.0 left it out), and the macOS archives of the release build again.

### Added

- Schedules (`crons[].schedule` of the gateway and `schedule: { cron: ... }` of
  a knowledge source) take `W#N` in the day-of-month field: the Nth business
  day (Monday to Friday) of the month in the time zone of the schedule.
  `0 8 W#2 * *` fires at 08:00 on the second business day of every month. A
  month with fewer than N business days is skipped, and public holidays are
  not known. The Quartz forms `15W` and `LW` (nearest business day) are not
  supported and are refused with a message that names `W#N`. See "Schedule
  syntax" in `docs/gateway.md`.
- `graphrt deploy --target lambda --direct --schedule JSON` (repeatable, and `--no-schedules`) runs an agent on a schedule
  with no one calling it: one EventBridge Scheduler schedule per `--schedule`, in a group of the function, calling its
  `live` alias with the run request an app would send. A fire is never retried. `--set scheduler_role_arn=ARN` names the
  role Scheduler uses (else the deploy makes one), `remove` deletes the schedules, and `deploy capabilities` lists
  `schedules` for the Lambda target. Fly.io and Cloud Run refuse the flag.

### Fixed

- `graphrt deploy add-api-key --json` prints the new key in its `result` line (`action` and `api_key` were missing, so the key
  could not be read).

## [0.13.0] - 2026-12-09

Direct deploys to AWS Lambda hold several named API keys, each revoked alone, and can read secrets from AWS Secrets Manager when the agent starts, so their values never sit in the function. The plugin marketplace gains `graphrt plugin publish`, beta channels and yanked versions, and agents gain Anthropic prompt caching, run recording and replay, self healing, fact provenance and a PII guard.

### Added

- `graphrt plugin publish <folder> --publisher <slug>` submits a plugin version
  to the plugin marketplace (plugins.graphrt.com) for review by Graphrt. It
  signs in with a graphrt collab account in the browser (kept in
  `~/.graphrt/marketplace-session.json`, owner only; `--sign-out` forgets it),
  packs the folder deterministically (git-tracked files, without `node_modules`
  and dotfiles) and uploads it with its exact size and sha256. The first
  submission claims the publisher name (`--publisher-name` is the name people
  see). Graphrt reviews each version in a pull request of
  Graphrt/graphrt-plugins, builds it again from the reviewed source and signs
  it; the publisher signs nothing. `graphrt plugin publish --status` lists the
  publishers and submissions with their review status. Feature
  `plugin-publish` (default).
- `graphrt plugin install --channel beta` installs a plugin's marketplace
  pre-release (a plugin without a beta gets its stable version), and
  `graphrt plugin search --channel beta` lists them. The static index has only
  stable versions (a note says so when it is used instead).
- `graphrt plugin install name@version --allow-yanked` installs a version the
  marketplace yanked, with a warning that says why; without it a yanked
  version is refused, and a channel never points at one.
- Installing or searching a deprecated plugin or skill warns with the reason
  (`DEPRECATED:` in search results).
- `graphrt skill install` and `graphrt skill search` read the marketplace
  first too, with the same checks and the static `index-v2.json` as fallback.
- Anthropic prompt caching: a system prompt of 4,000 characters or more is sent as a block with
  `cache_control: ephemeral` (`AnthropicConfig::cache_system`, on by default; the provider caches only above its own
  minimum and ignores the mark below it), so instructions sent again on every call of a conversation are read from
  the cache. `Usage` has `cache_read_tokens` and `cache_write_tokens` (counted in `prompt_tokens`, left out of JSON
  when zero).
- Approvals in chat. A button of an approval (Slack, Teams, Telegram, WhatsApp) now carries a token of the request it was sent for (`ap.<token>.<n>`): a tap answers that request, once, and no longer whichever request waits in front of the approver's list. The token is made from the run, the node and the pause, so a button still answers after a restart with `--store`, and a button of an earlier pause of the same node, or of a request that expired or was answered in the inbox, answers nothing ("already answered"). A tap of someone who is not in `approvers` is ignored.
- A WhatsApp channel can ask approvers for a decision: `approvers`, `notify` (the same numbers) and `approval_template: { name, language, buttons }` in the channels file. An approver who has not written in the last 24 hours gets the approved template with quick reply buttons carrying the same tokens; one who has gets plain reply buttons. WhatsApp `notify` stays refused for anybody who is not an approver. `WhatsAppCloud::send_template_with_buttons` sends a template with quick reply payloads. See `docs/approval-chat.md` and `examples/approval-chat/`.
- A typed answer in a chat names its request. Every approval question now ends with a short code (`code a3f2`). With one request waiting, "1" or "approve" answers it as before. With several waiting for the same approver, a typed reply that could answer any of them answers none: the bot lists them with their codes and the approver writes `a3f2 1`. The code works after a restart on a channel that only handles approvals, is used up with its request, and only an approver's message counts. Buttons stay bound to their request as before.
- A `human-input` step with several fields can be filled in the chat (WhatsApp, Slack, Teams, Telegram): the question offers `Fill in the form`, the bot asks the fields one at a time, checks numbers, dates (`2026-03-31` or `31/03/2026`), choices and yes or no, says what is wrong and asks again, takes `skip` for an optional field and `cancel` to stop, asks the action when the node has several, and the run continues when everything is in. The answers given so far are kept in memory only: after a restart the form starts again, and nothing is sent before it is complete. The approvals inbox works as before.
- `human-input` fields can list `options` (for `type: select`). They are reported in the pause data and shown as numbered choices in a chat. See `docs/approval-chat.md` and `examples/approval-chat/expense-claim.yaml`.
- A reply to the question message of an approval answers that request, with no code (WhatsApp "reply", a thread reply in Slack), also when several requests wait for the same approver and also after a restart with `--store`. A reply to the question of a request that was answered or expired says "already answered" and never falls on another request. `InboundMessage::reply_to` of `graphrt-channel` carries the id of the message replied to. The code stays as the fallback.
- A form filled in the chat survives a restart of the server: the answers given so far are kept in the run store (shared objects of `--store`) after every field, and the approver goes on with the field that was asked. Nothing is sent to the run before the form is complete. The form ends with the time limit of its request, and is deleted when it is sent, cancelled or its request is over. See `docs/approval-chat.md`.
- `graphrt estimate WORKFLOW` (and `graphrt run --estimate`) shows what a run is
  expected to cost, in rupiah and dollars with a range, before it runs: from the
  tokens of a recording (`--recording FILE`, or `--replay FILE` with
  `run --estimate`) or from the workflow's model nodes. `graphrt savings
  WORKFLOW --recording FILE` finds the model nodes a cheaper model can serve as
  well: it shows the candidates and what the test costs, and with `--yes` replays
  the recording on them (tools and data come from the recording, only the model
  calls are made), compares the answers and says which nodes to move and what
  that saves, with the routing rule to apply. Answers the local check cannot decide
  can be settled by a cheap judge model (`--judge`), with its cost shown first and capped. Prices and the comparison come
  from a graphrt-router (`--router-url`, `$GRAPHRT_ROUTER_URL`,
  `$GRAPHRT_ROUTER_TOKEN`). Behind the `cost` feature, which the slim builds
  leave out ([docs/cost.md](docs/cost.md)).
- Provenance of figures: the `fact-set` node collects the figures of a report as facts with an
  id, a value and a source (node, query, file, row, column, time), `grounding.cite` of the
  `llm` node makes the narrative cite them as `[[id]]` and checks each figure against the facts
  its sentence cites (`unsourced`, `mismatch`, `unknown_fact`; `on_fail: error` stops the run),
  `graphrt run --provenance-out FILE` writes the trace as JSON and `graphrt trace` reads it back
  (one fact, or the fact behind a figure). The example `examples/provenance/crm-report.yaml`
  runs offline. Behind the `fact-set` and `provenance` features, which the slim builds leave out.
- `kind: replay` providers (recorded model responses) are now in the default CLI, so offline
  examples run with `graphrt run --providers`.
- `graphrt-util` gets the feature `sigv4` (module `sigv4`): AWS Signature Version 4
  header signing (`AwsCredentials`, `SigningRequest`, `canonical_request`,
  `authorization`, `amz_date`, `uri_encode`, `signing_key`). The two copies in
  `graphrt-llm` (Bedrock) and `graphrt-provider-aws` were the same code and are gone.
- New crate `graphrt-util` with the small helpers that were copied between crates:
  hex, constant time comparison, HMAC-SHA256, `Retry-After` parsing and one factory
  for `reqwest` clients. The copies in the gateway, channel, console, collab, AWS,
  Azure, GCP, Fly, Kubernetes, files, skill, bundle, plugin scan, OpenTelemetry, MCP,
  image, RAG, HTTP and connect crates are gone. Behavior is unchanged. A hex string
  of a bundle key or signature now has to be hex digits only (a leading `+` in a
  pair was accepted before by accident).
- `--inputs-json` of `graphrt run` (and `graphrt plugin run`) takes the JSON
  object inline when the value starts with `{`, besides a file path or `-` for
  stdin. A file whose name starts with `{` is still read as a file, so no
  command that worked before changes.
- Direct deploys to AWS Lambda hold several named API keys. `graphrt deploy add-api-key NAME`, `revoke-api-key NAME` and
  `list-api-keys` manage them, a key is kept as a SHA-256 digest (`GRAPHRT_API_KEYS`) and shown once, the others keep
  working, and an older deployment keeps its plain key. `graphrt serve` admits every named key (features
  `named-api-keys`).
- `graphrt deploy --target lambda --direct --secret NAME=arn:aws:secretsmanager:...[#field]` keeps only the reference.
  `graphrt serve` reads the value from Secrets Manager when it starts (feature `secret-refs`), the role gets a
  `graphrt-secrets` policy for those ARNs, and a secret that cannot be read stops the start with the name, the ARN and
  the reason. See docs/deploy-direct-aws.md.
- `pii_guard: off|warn|block` on the `llm` node, and at the top of a document as the default of its
  `llm` nodes: what the model is sent is checked locally for email, phone, NIK, NPWP, card and bank
  account numbers, so a workflow cannot forget a guard node. `block` fails with `pii_detected` before
  the call, naming the type, count and place, never a value. Masked tokens such as `[EMAIL_1]` pass.
  Behind the `pii-guard` feature (default CLI, not the slim builds). Example `examples/pii-guard/`.
- `fact-set` `tables`: one fact per chosen cell of a query result or a file, with its row and column,
  limited by `max` (`fact_limit` rather than lost rows, or `on_over: truncate`).
- `fact-set` records the statement, parameters and connection (no credentials, secrets shown as
  `[secret]`) of a SQL node as the source of the facts read from it (`capture_sql: false` turns it off).
- The `[[id]]` markers of `grounding.cite` are removed from structured (JSON) answers like from text,
  `draft` keeps the original and the trace keeps what was cited.
- `graphrt plugin check <folder or .tar.gz>` scans a plugin offline with the
  rules of the plugin marketplace (archive, manifest, leaked secrets, lockfile,
  patterns in the JavaScript) and prints the findings as text, JSON or markdown.
  A folder is packed the way `graphrt plugin publish` packs it. `--baseline`
  reports what a version adds to the last published one, `--write-baseline`
  saves what a version can do, `--strict` also fails on findings a reviewer
  would read. Exit code 1 when a `block` finding rejects the plugin. Behind the
  `plugin-check` feature, which the slim builds leave out.
- Plugins: a plugin version that the marketplace yanks as malware (reason starting `security:malware: `, read only from a verified head) is refused by `graphrt plugin install` (`--allow-yanked` does not override it, `--allow-malware NAME@VERSION` does, with a warning) and an installed one is disabled and moved to quarantine. What disables it is kept in `~/.graphrt/plugins-state/`, outside the plugin's folder. `graphrt run` and `graphrt serve` check the installed plugins against the last verified head at start and refresh it in the background (2 seconds, every 6 hours at most; `GRAPHRT_PLUGIN_YANK_CHECK=off` turns it off, a project's `graphrt.yaml` cannot: `plugin_yank_check` there is ignored with a warning).
- `graphrt plugin run <plugin> <operation>` runs one operation of a plugin from
  the command line and prints its outputs as JSON on stdout, for tests and CI
  (`--input key=value`, `--inputs-json`, `--timeout-ms`). It runs as a one node
  workflow on the engine and plugin host of `graphrt run`, so permissions, trust
  and limits are unchanged. Exit codes: 0 succeeded, 1 failed, 2 unknown plugin or
  operation or bad inputs, 3 paused, 4 aborted. Behind the `plugin-run` feature,
  which the slim builds leave out.
- Plugin sandbox, isolated level. On Linux with bubblewrap installed, a plugin that declares `permissions.domains` runs in a network namespace whose only way out is graphrt's proxy (through a forwarder and a Unix socket), so `domains` is a boundary and not only a guard. `--plugin-sandbox-level auto|guard` (or `GRAPHRT_PLUGIN_SANDBOX_LEVEL`): `auto` uses it when it works, and `--plugin-sandbox enforce` then refuses a plugin with `domains` on a machine without it, with how to install it, unless `guard` accepts the weaker level. Landlock and seccomp still apply inside. `exec` stays a guard rail. macOS and Windows keep refusing in `enforce` and warning in `warn`, now with a message that says what to do.
- Plugin permissions on update. graphrt records the permissions approved for each installed plugin (in `~/.graphrt/plugins-state/`) and `graphrt plugin install` compares a new version to them, from the catalog, git or a folder. The first install shows what the plugin asks for, the same or fewer permissions install, and more (a new domain, folder, program, secret, or dropping the declaration) stops with the difference until `--approve-permissions`. `graphrt plugin remove` forgets the approval.
- Plugin sandbox. A process plugin declares what it needs in `permissions`:
  `domains` (hosts it may connect to), `fs` (`read` and `write` folders),
  `exec` (programs it may start) and `secret_names` (the only secrets it receives
  in plaintext). On Linux graphrt runs such a plugin confined with Landlock and
  seccomp (files, secrets and the environment of graphrt are enforced by the
  kernel), and its network goes through a local proxy that only tunnels the
  declared hosts. `domains` and `exec` are guards that keep an honest plugin to
  what it declared, not a security boundary against a hostile plugin. `--plugin-sandbox off|warn|enforce` (or
  `GRAPHRT_PLUGIN_SANDBOX`, default `warn`): `warn` confines the plugins that
  declare permissions and warns about the ones that declare nothing or that this
  host cannot confine (macOS, Windows, kernels without Landlock), `enforce` refuses them. Plugins that declare nothing keep working
  in `warn`. See `docs/plugin-sandbox.md`. Behind the `plugin-sandbox` feature
  (graphrt-plugin: `sandbox`), which the slim builds leave out: they refuse a
  manifest that uses the new keys as having unknown fields.
- New crate `graphrt-plugin-scan`: an offline security scan of plugin archives
  (`.tar.gz`) with rules for the archive (zip slip, links, decompression bombs,
  names that collide on Windows and macOS), the manifest, leaked secrets,
  dependencies in the lockfile and patterns in JavaScript. The code is read with a
  real parser (oxc), strings are folded, and what the scan cannot be sure of
  (a file that does not parse, a computed module name, `eval` reached by an alias,
  a file kind it cannot read) is a review finding and never clean. It computes what
  a new version adds to the last published one, and writes JSON, markdown and text
  reports. It reads only the bytes it is given, enforces every size and depth bound
  while reading and runs no plugin code.
- `graphrt serve` checks the installed plugins against the marketplace's yanks every 6 hours at most while it runs (`GRAPHRT_PLUGIN_YANK_CHECK=off` turns it off). A plugin that is running and turns out to be yanked as malware has its process stopped, the request in flight to it fails with the reason, and later ones do too. A skill installed from the catalog that is yanked as malware is turned off with the reason (`disabled_by_rule` in its entry, `Error::DisabledByRule`), and an agent that lists it fails with that reason. Rust: `SkillEntry` has a new field `disabled_by_rule`, `graphrt_skill::Error` a new variant `DisabledByRule`, `graphrt_plugin::CallError` (with `yank-disable`) a new variant `Revoked`, and the `Transport` trait a new method `stop` with a default.
- A plugin that is stopped while `graphrt serve` runs has its process group killed with the `kill` system call (`rustix`, already used by the gateway) instead of the `kill` executable, which a distroless image does not have, so its children and grandchildren die too. Revoking no longer waits for a plugin that is starting. `GRAPHRT_PLUGIN_YANK_CHECK_EVERY` is capped at 6 hours and a process asks the marketplace at most every 5 minutes.
- Recording and replaying cover the rest of a run. Embeddings (`knowledge-index`
  and long term memory), image generation, and the `knowledge-retrieval`, `code`
  and `document-extractor` nodes are recorded, and so are the WebAssembly plugin
  nodes of a `.grt` bundle. A replay needs no embedding key, no vector store and
  no image key. `graphrt serve` and `graphrt eval` take `--record`, `--replay`,
  `--record-missing`, `--redact` and `--ignore`. New `graphrt recording show FILE`
  sums up a recording node by node (models, tokens, time) and `graphrt recording
  diff A B` shows how two recordings differ, for example two models or two
  versions of a workflow. Calls now carry an optional `ms` and the format has a
  new `embedding` kind ([docs/recording.md](docs/recording.md)).
- `graphrt run --record FILE` keeps every call that leaves a run (model, tool,
  plugin and HTTP calls, with inputs and outputs, credentials and authorization
  headers removed) in one JSON Lines file, and `--replay FILE` serves them
  again: the same answers, no network, no cost. A call the recording does not
  have fails the run with the node and what differs. `--record-missing` makes
  those calls for real and adds them. Calls are matched on what they ask, not
  on times, UUIDs or model call ids. `--redact` and `--ignore` (or a
  `recording:` block in `graphrt.yaml`) name more fields to keep out of the file
  and to leave out of the comparison. New crate `graphrt-record` reads and
  writes the format ([docs/recording.md](docs/recording.md)). Behind the
  `record` feature, which the slim builds leave out.
- `graphrt-plugin`: `TRUSTED_CATALOG_PUBLIC_KEYS` lists a second offline backup
  key (`A36570A49E8797F7`), so a later rotation of the catalog key does not
  need a client release first.
- `graphrt heal WORKFLOW --recording FILE`: when a node fails because something outside the workflow changed (a renamed field, a new data format, a moved endpoint or parameter), a model proposes the smallest edit of the YAML. The edit passes a guard (never secrets, permissions, plugins, tools, models, hosts or the structure of the graph), is run against the recording of the failed run and against the recordings of earlier good runs (`--also`), and only then shown as a diff. Failures no edit fixes (a refused key, a quota, a network that is down, a logic bug) get no proposal and no model call. `--max-rounds` and `--max-tokens` limit the cost, `--apply` writes the fix, `--continue` runs the workflow again from the recording. Behind the cargo feature `heal` (release binaries have it, the slim builds do not), new crate `graphrt-heal`. See `docs/self-healing.md`.
- The OpenAI-compatible provider reads the `x_graphrt` field a Graphrt router puts in its answer (the tier, the model
  that served, the model the call is priced as, whether a backup answered and why) and gives it as
  `ChatDelta::Served(ServedBy)`, which `collect` keeps in `ChatResponse::served`, so a host can log how a call was
  routed without a proxy.
- `WebPush::broadcast(message, is_urgent)` (cargo feature `web-push`) sends one JSON
  message of the host's own to every Web Push subscription and forgets the ones the push
  service says are gone, answering how many took it. Hosts that embed graphrt (Graphrt
  Desktop and Studio) use it for notices that are not about a run. `Notifier::notify` for
  run notices now goes through it, with the same messages as before.

### Changed

- The remaining copies of hex, HMAC-SHA256, constant time comparison and `reqwest`
  client builders in `graphrt-cli`, `graphrt-llm`, `graphrt-plugin`, `graphrt-console`,
  `graphrt-collab`, `graphrt-memory` and `graphrt-http` now use `graphrt-util`.
  Behavior is unchanged, with two public API effects: `graphrt_llm::bedrock::AwsCredentials`
  and `graphrt_provider_aws::auth::AwsCredentials` are now the same type
  (`graphrt_util::sigv4::AwsCredentials`), and the implicit Cargo feature `rustls` of
  `graphrt-llm` and `graphrt-plugin` is gone (use `http`, as before). The error text of
  a client that cannot be built is now `cannot build the HTTP client: ...` everywhere.
  The `Retry-After` readers of the LLM providers (`retry-after-ms`, fractions) and of the
  `http` node (capped at one hour) keep their own rules, now locked by tests.
- Providers file: a provider is built when a model node, a fallback or `--model`
  uses it. Before, one provider with an unset `api_key_env` (or `${VAR}`)
  stopped every run with `provider openai: environment variable OPENAI_API_KEY
  is not set`, even when no node used it. Now the file loads, and a call to a
  provider without its variable fails with the same message, naming it. A
  fallback fails only when a call fails over to it. Mistakes in the entry
  itself are still errors when the file loads.

### Fixed

- The `attribution` check of `grounding` flags fewer true figures: a figure followed by a linking word and an entity
  ("938 followers in B", `link_words`: in, for, di, pada, untuk) is given to that entity, a number written as part of
  an entity's name ("Store 12" for "Store 12 Downtown", `skip.entity_numbers`) is no figure, and "versus", "compared",
  "sementara" and "dibandingkan" start a new clause like "while". `link_words: []` and `entity_numbers: false` give the
  old behaviour back.
- `graphrt gateway` and `graphrt deploy`: when the HTTP client of the callback
  outbox or of the local deploy driver cannot be built, the command now fails with
  that error. Before, it silently used a client without a timeout.
- Knowledge ingest and the document extractor also read the `'` and `"` text
  operators inside Form XObjects of a PDF, nested forms included. Before, text
  written that way inside a form was dropped. A PDF whose forms draw each other
  in a loop, or nest more than 16 deep, no longer overflows the stack and
  aborts the process: the drawing that would recurse is skipped. PDFs without
  these operators or loops extract as before.
- Knowledge ingest and the document extractor no longer burn CPU on a PDF
  whose Form XObjects draw each other many times over (a wide tree of forms,
  each drawing the next one several times, runs the last form billions of
  times). Per page, the content of forms the extractor runs is capped. A page
  past the cap runs each form once, where it is first drawn, and skips the
  later drawings of it. Pages under the cap, which is every ordinary PDF,
  extract as before.
- Knowledge ingest and the document extractor read every line of PDFs that
  move to the next line with the `'` and `"` text operators (Ghostscript's
  `ps2pdf` writes all lines but the first that way). Before, only the first
  line of each page was kept. PDFs without these operators extract as before.
- Plugin sandbox: a folder variable in `permissions.fs` must be in graphrt's namespace, `GRAPHRT_PLUGIN_<PLUGIN>__<WHAT>_DIR` with a double `_` after the plugin name (the name in capitals, `-` as `_`), so that it is a name the person who runs the plugin sets on purpose and not one that another program defined (`NVM_DIR`, `AZURE_CONFIG_DIR`), and so that a plugin never takes the folder of one whose name begins with its own (`openai` and `openai-audio`). A plugin with a `_` or two `-` in a row in its name cannot use a folder variable. This changes the variables of plugins that name a folder. `GRAPHRT_BWRAP` is held to the same rule as the system `bwrap` (absolute, owned by root, in root's closed folders, resolved once). The scratch and proxy directories of a graphrt that was killed are removed by the next start, through a lock file that a plugin cannot reach and that is opened without waiting. `graphrt plugin list` shows the folders that variables resolve to.

### Security

- Spreadsheet reading: calamine 0.39, which fixes RUSTSEC-2026-0628 (a crafted
  .xls, .xlsb or .ods could panic the reader or allocate without bound).

## [0.12.1] - 2026-12-02

Invites to a team on the collaboration server now work in the browser: the
invite page signs in and joins, and can send people back to their web app
(Graphrt Studio). `graphrt plugin install` and `graphrt plugin search` read the
signed plugin marketplace, and coding agents get Graphrt skills with a one
command installer.

### Added

- `graphrt-plugin`: `marketplace` module (feature `catalog-signature`) with
  the signed documents of the plugin marketplace (plugins.graphrt.com): types
  for the `graphrt.head/1` head and `graphrt.release/1` release statements,
  `verify_head` (signature, trusted comment, expiry, and a `seq` that may never
  go back), `verify_statement` (signature, and the head must pin exactly those
  bytes for that name and version) and `select_version` (a pinned version, else
  the `stable` / `beta` pointer, never a yanked one unless asked for). No I/O:
  the CLI and Graphrt Desktop share the checks.
- `graphrt plugin install <name>[@version]` and `graphrt plugin search` read
  the plugin marketplace (plugins.graphrt.com) first: every published version
  can be installed by `name@version`, and only documents that verify against
  the signed head are used (its `seq` is kept in
  `~/.graphrt/plugin-marketplace-state.json` and may never go back; a yanked
  version is refused). When the marketplace cannot be reached, or its head
  expired, the static signed index is used as before (a note on stderr). A
  marketplace document that does not verify is an error, with no fallback.
  `--marketplace <url>` / `$GRAPHRT_MARKETPLACE` name another one (`off` turns
  it off), and `--index` / `$GRAPHRT_PLUGIN_INDEX` mean the static index only.
- `graphrt-plugin`: `TRUSTED_CATALOG_PUBLIC_KEYS` also lists an offline backup
  key (`2379D7AFFD403D09`), so the catalog key can be rotated after a
  compromise without waiting for every user to update first.
- Skills for coding agents in `skills/`: an entry skill plus
  `graphrt-workflows`, `graphrt-plugins`, `graphrt-agents` and
  `graphrt-debugging`, installed with
  `curl -fsSL https://raw.githubusercontent.com/Graphrt/graphrt/main/skills/install.sh | sh`
  into `~/.claude/skills` and `~/.agents/skills` (or `--project DIR`). Every
  example is validated or run against the binary in `cargo test`, see
  [docs/agent-skills.md](docs/agent-skills.md).
- `graphrt collab`: the invite page (`<public_url>/join#<code>`) joins in the
  browser. It shows the workspace and role, signs in with the server's
  identity provider and redeems the invite as Desktop does, then signs the
  browser out again. The code stays in the URL fragment. With
  `?return_to=<url>` it offers a way back to the app once joined: the address
  must be one of the new `auth.web_clients[].return_urls`, matched exactly.
  Desktop instructions stay on the page, and are the only way on a server
  without an identity provider.

## [0.12.0] - 2026-12-02

0.12.0 lets web apps work with the collaboration server: a registered web app
(such as Graphrt Studio) signs people in through it, can serve it inside its own
server, and sync sessions stay open behind Cloudflare and load balancers thanks
to keepalive pings. A hosted server can give some workspaces other quotas, a new
`knowledge-list` node reads knowledge base documents, `GET /v1/runs` lists a
verified user's own runs, and embedding and image costs count against the run's
cost budget. Some public Rust structs gained fields (see **Changed** and
`docs/upgrading.md`). Workflow files, bundles and the CLI need no change.

### Added

- `graphrt collab`: web apps sign people in through the server.
  `auth.web_clients` registers a web app (e.g. Graphrt Studio) as a
  confidential client: its `redirect_uris` match exactly, and its server trades
  the code with `client_id` and `client_secret` (the config holds the secret's
  SHA-256). `GET /v1/auth/login` also takes `client_id` and `device_name`. In
  Rust: `client::Api::exchange_web_code`.
- `graphrt collab`: an app with its own axum server can serve the
  collaboration server inside it (`server::http::router` under the path of
  `public_url`, `server::http::start_housekeeping`).
- `graphrt collab`: `limits.by_workspace` gives some workspaces other project
  and member quotas (a bigger plan on a hosted server).
- `knowledge-index` and `knowledge-retrieval` count what embedding costs: the
  `input_per_million` price of the embedding model in the providers file
  (under the embedder's name in the knowledge config, or its new `provider`
  key) prices the tokens the API reports, else four characters a token. The
  cost is the node's `usage.cost_micros` and part of the run's, the tokens
  its `embedding_tokens` metadata. Under a cost budget each call is checked
  before it is made (`limit_exceeded`), and a paid embedder without a price
  fails the node with `price_missing`. The `local` and `hash` embedders need
  no price.
- The `knowledge-list` node lists the documents of a knowledge dataset page by
  page (`limit` up to 100, `after` cursor, `next` output) with an optional
  metadata filter (`metadata_filtering_conditions`, templated values), or
  reads one document with `document_id`. Each document comes back as
  `{document_id, title, text, metadata}`, its text put back together from the
  chunks. A `scope: user` dataset lists the run's user's documents only, and a
  run without a user fails with `invalid_input`. Rust API:
  `KnowledgeBase::list_documents_as` and `KnowledgeBase::document_chunks_as`.
- `GET /v1/runs` accepts a verified user token (`--verify-jwt`): it lists only
  the runs started with that user's token (`workflow`, `status`, `limit` and
  `cursor` as before), each record filtered as `GET /v1/runs/{id}` filters it
  for the user. The API key and device tokens still list every run, and chat
  guests list nothing. The TypeScript client's `listRuns` works with
  `userToken`.

### Changed

- `image/generate` refused by the run's cost budget no longer fails with
  `tool_error`. An image the run cannot afford stops the run with
  `limit_exceeded` (also with `ignore_tool_errors`, and in an `agent` node,
  which no longer asks the model again), and an image without a price fails
  with `price_missing`, the error types of a model call. An app can tell "not
  enough credit" from a failed generation by the run's `error_type`.
- Under a cost budget, a paid embedder (`openai`, `openai-compatible`,
  `ollama`) without a price in the providers file now fails a knowledge node
  with `price_missing`. Add its `input_per_million` (`0` for a free local
  server) or run without a cost budget.
- Rust API: `ToolOutput` gained `error_type` (feature `tool-error-types` of
  `graphrt-core`, on with `graphrt-image` and `graphrt-llm/image-prices`) and
  `ToolOutput::typed_error`. `RagError` gained `LimitExceeded` and
  `PriceMissing`, and `Embedder` gained `is_paid`, `embed_documents_counted`
  and `embed_query_counted` (with defaults). `ToolOutput` literals already
  need `..Default::default()` since `cost_micros`.
- Rust API of `graphrt-collab`: `AuthConfig` gained `web_clients` and `Limits`
  gained `by_workspace`. Struct literals add them or use
  `..Default::default()` (docs/upgrading.md).
- Rust API, breaking: `graphrt_core::store::RunFilter` gained
  `verified_user` (only runs started with that user's verified token, applied
  by `page_of`, so every `RunStore` built on it filters by it). A struct
  literal needs the field, or `..Default::default()`.

### Fixed

- `graphrt collab`: the server and `LiveProject` ping an open sync session
  every 30 seconds, so a proxy in front (Cloudflare, a load balancer) no
  longer closes a quiet one. A session silent for 90 seconds is closed and the
  app reconnects.

## [0.11.0] - 2026-12-02

0.11.0 is 0.10.0 plus the changes below. It was prepared as 0.10.1, which was
never released: features landed before its tag, and their public Rust
structs gained fields, which breaks struct literals, so the version is a minor
one (see **Changed** and `docs/upgrading.md`). Workflow files, bundles and the
CLI need no change. Model failover now works across providers: a fallback of
another API no longer gets parameters only the primary's API knows, and Claude
4.1 and later no longer fail when `temperature` and `top_p` are both set. A
new `knowledge-index` node writes knowledge base documents, datasets can keep
each user's documents apart, plugin nodes can take and return files,
`image/generate` takes reference images, and runs report what they cost
(`usage.cost_micros`). Releases also stop waiting for macOS runners.

### Added

- `knowledge-index` node: workflows add, replace and delete knowledge base
  documents (`document` with templated `document_id`, `text`, `title` and
  `metadata`, or many from `documents_selector`). It reports
  `{stored, skipped, removed}` chunks, checks a whole batch before the first
  write (`max_documents`, `max_text_chars`, metadata size, reserved keys, no
  secrets or files) and never embeds unchanged text again.
- `scope: user` on a dataset of the knowledge config keeps each user's
  documents apart. `knowledge-index` writes and `knowledge-retrieval` reads
  only the partition of the run's user (`sys.user_id` with its source), with
  no metadata filter in the workflow, and a run without a user is refused.
  `POST /v1/knowledge/retrieve` takes `user` for such datasets.
  `KnowledgeBase::retrieve_as`, `upsert_document_as`, `delete_document_as`
  and `set_scope` are the library side.
- Plugins: `permissions.files: [read, write]` in a plugin manifest lets its
  nodes work on files. With `read`, file values in a node's config arrive with
  their bytes (a read only copy in a per request temporary directory for
  process plugins, inline base64 up to 4 MiB for HTTP and WebAssembly
  plugins), images after the same check as `vision` inputs. With `write`, a
  node returns `{"$file_out": {"path" | "data_base64", "name", "mime"}}` and
  the host keeps the file in the `--workspace` (in the run user's directory
  with `--workspace-per-user`, type checked against the bytes) and puts a file
  value in its place. `limits.max_file_bytes` (default 32 MiB) bounds each
  file. The Python, TypeScript and Rust SDKs add `read_file` / `readFile`,
  `file_out` / `fileOut` / `file_out_path` / `file_out_bytes` and the
  request's `output_dir`. Hosts announce the `node_files` feature.
- `image/generate` takes reference images: `images` lists up to 4 paths or
  file values of the workspace (a photo to edit, a person or a garment to
  keep). They pass the same gate as `vision` inputs and must be in the
  caller's view of the workspace (the user's own directory with
  `--workspace-per-user`). Gemini receives them as `inlineData` parts, the
  OpenAI images API as an edit (`/images/edits`).
- What a run cost is reported: `usage.cost_micros` of each node and of the
  run, in the terminal event, the blocking result and the run record, for
  priced model calls and priced tools.
- `per_image` prices in the providers file for the model of `--image-model`
  (one number, or a price per size with a `default`). Each image is charged to
  the run's cost budget, and under a cost budget an image the run cannot
  afford, or one without a price, is refused before the provider is called.
- The `tool` node takes `tool_context` (per-run values beside the arguments,
  as on the `agent` node), so a workflow can call the workspace tools of a
  `--workspace-per-user` server with the user's scope.
### Changed

- Rust: public structs of `graphrt-plugin-sdk`, `graphrt-plugin` and
  `graphrt-rag` gained fields for plugin files and datasets per user
  (`RunRequest.output_dir`, `Permissions.files` and `Limits.max_file_bytes`
  with the `files` feature, `DatasetConfig.scope`, `DatasetDetails.scope`).
  Struct literals of them need the new field (see `docs/upgrading.md`).
  Workflow files, bundles, plugin manifests and the CLI need no change.
- Releases no longer wait for macOS runners: the GitHub Release, the images,
  crates and npm go out once the Linux and Windows jobs pass. The darwin
  archives and the Swift package follow on the same GitHub Release when the
  macOS jobs finish, with `SHA256SUMS` written again, and the release notes say
  so until then. The Homebrew tap waits for the darwin archives instead of
  failing.
- Rust API: `graphrt_core::event::Usage` gained `cost_micros`,
  `ToolOutput` gained `cost_micros`, `ToolCallContext` gained
  `remaining_cost_micros` and `graphrt_image::GenerateRequest` gained `images`.
  Struct literals of these types need the new field or `..Default::default()`.
### Fixed

- Claude 4.1 and later (Haiku 4.5, Sonnet 4.5 and 4.6, Opus 4.1 and later)
  refuse `temperature` and `top_p` in one request. With both set, the
  `anthropic` and `bedrock` providers now send these models the temperature
  only, and the step's `warnings` name `top_p`. Before, the request failed
  with "`temperature` and `top_p` cannot both be specified for this model",
  as the primary model and as a `model.fallbacks` entry. Earlier Claude
  models and other models still get both.
- `model.fallbacks`: a fallback of another API than the primary's no longer
  gets the primary's provider-specific `completion_params`. OpenAI's
  `presence_penalty`, `frequency_penalty`, `logit_bias` and the like were sent
  to Bedrock (`additionalModelRequestFields`), Gemini or Anthropic, which
  refused them, so the failover itself failed. Such a fallback now gets only
  the parameters its API has an equivalent for (`seed` for Gemini, `top_k`
  and `thinking` between Anthropic, Gemini and Claude on Bedrock), and the
  step's `warnings` name the ones left out, without their values. The common
  parameters (`temperature`, `top_p`, `max_tokens`, `stop`) still reach every
  fallback, and the primary model and fallbacks of the same API are unchanged.
  `ChatModel::param_dialect` (default `None`) tells which API a custom model
  speaks.
- `image/generate` with `output: x.png` stored the bytes the provider sent,
  JPEG from Gemini, under the `.png` name. The image is now encoded in the
  format its name asks for, and a generated name follows the format that came
  back.

## [0.10.0] - 2026-12-02

0.10.0 adds checks of values and numbers for reports. A new `rule-check` node
checks values against declarative rules with a severity and a message, the
`compare_numbers`, `number` and `percent` template filters compare and write
numbers, and `graphrt eval` gains a `numbers` assertion. `plugin_env` in
`graphrt.yaml` gives process plugins their settings, so such a project runs
with `graphrt run` alone, and `graphrt plugin install` picks the build of the
running platform for plugins with native dependencies. Direct deploys can
carry Bedrock keys for a Claude backup model. Four structs of the
`graphrt-cli` library gained a field, which breaks struct literals (see
**Changed** and `docs/upgrading.md`).
Workflow files, bundles and the CLI need no change.

### Added

- Templates: the `compare_numbers(reference)` filter compares the numbers of a
  text with those of a reference text, read and matched as `check: numbers`
  reads them with rounding both ways, and gives the numbers in both, only in
  the text and only in the reference with their counts, for an evaluation
  report per section (`graphrt_core::grounding::compare_numbers`, feature
  `compare-numbers`).
- Templates: the `number(decimals=0)` and `percent(decimals=2)` filters write
  numbers with thousands separators and a fixed number of decimals, for
  `rule-check` messages such as `{{ facts.share | percent }}` (feature
  `number-format`, turned on by `rule-check`).
- `graphrt eval`: the `numbers` assertion scores the share of a reference
  text's numbers the output states, passes at `threshold` (default 1) and names
  the missing and the added numbers in its reason.
- Project config (`graphrt.yaml`): `plugin_env` gives process plugins their
  settings by plugin name (`plugin_env: { pptx-template: { PPTX_TEMPLATE_OUTPUT_DIR: ./out } }`),
  so a project whose plugins read folders or limits from their environment
  runs with `graphrt run` alone. Items starting with `./`, `../` or `~/` are
  made absolute against the config's folder; each variable must be one the
  plugin's `permissions.env` asks for. Read by `run`, `serve`, `validate`,
  `inspect` and `plugin prepare`. `graphrt_cli::extensions::PluginOptions` and
  `PluginArgs` gained an `env` field (struct literals need it, or
  `..Default::default()`).
- `rule-check` node: declarative checks of values, such as the quality checks
  of a report's numbers. Each rule has an expression (`when`, Jinja2 syntax),
  a severity (`error`, `warning`, `info`), a message and an optional section,
  and `for_each` checks every item of a list. Outputs `flags`, `passed`,
  `errors`, `warnings`, `infos` and `notes`; `on_fail: error` fails the run on
  an error flag (kind `rule_check`). Cargo feature `rule-check` (default, not in
  the slim builds).
- A `forbid` or `require` list of `text-check` (and of `revise.checks` of the
  `llm` node) may mix written rules and selectors of computed lists, so fixed
  style rules and rules computed from the facts go in one list.
- `graphrt deploy capabilities`: `model_providers` lists `bedrock` (Claude and
  the other AWS Bedrock models), with `AWS_REGION`, the two credential sets an
  app may send (`env_one_of`: access keys, or `AWS_BEARER_TOKEN_BEDROCK`) and
  `targets` (Fly.io and Cloud Run; Lambda refuses `AWS_*` secrets). An app
  can now send the keys of a Bedrock backup model (`model.fallbacks`) to a
  direct deploy. A deployed server already built Bedrock from these variables.
- `graphrt plugin install <name>`: catalog entries with `platforms` (one
  tarball per `<os>-<arch>`, such as `linux-x64`, `darwin-arm64` or
  `win32-x64`, for plugins with native npm dependencies) install the build of
  the running platform, with the same sha256, size and https checks. A
  platform without a build is an error naming it and the platforms that have
  one, never a fallback to the top-level tarball. Entries without `platforms`
  install as before.

### Changed

- Breaking for Rust users of the `graphrt-cli` library: `project::Project`
  gained `plugin_env`, `args::PluginArgs` and `extensions::PluginOptions`
  gained `env`, and `plugin_catalog::index::CatalogEntry` gained `platforms`. Struct literals need the field or `..Default::default()`
  (`docs/upgrading.md`). The public crates `graphrt-core`, `graphrt-llm`,
  `graphrt-plugin-sdk` and `graphrt-bundle` have no API break.
- Releases start from CI: merging the `chore(release): X.Y.Z` PR tags `vX.Y.Z` and
  runs the release workflow (`release-tag.yml`), and every release deploys its
  `-collab` image to https://collab.graphrt.com with a backup first and an automatic
  rollback when `/v1/info` does not report the new version (`collab-deploy.yml`).

### Fixed

- `llm` node: the `model` and `provider` metadata of its `node_succeeded`
  event name the fallback model that answered after a failover
  (`model.fallbacks`), not the model the node was set to. The cost was
  already charged at the answering model's price.
- The Homebrew tap (`brew install graphrt/graphrt/graphrt`) follows the
  releases again: the release workflow publishes the formula to
  Graphrt/homebrew-graphrt once the GitHub Release is out, after checking the
  four macOS and Linux archives against `SHA256SUMS`. The tap had stayed at
  0.6.2. A tap failure leaves the release green and shows as a warning in its
  summary, and `gh workflow run homebrew-tap.yml -f tag=vX.Y.Z` publishes the
  formula of an existing release.

## [0.9.0] - 2026-12-01

0.9.0 is 0.8.0 plus the changes below. It was prepared as 0.8.1, which was
never released: three public Rust structs gained fields, which breaks struct
literals, so the version is a minor one (see **Changed** and
`docs/upgrading.md`). Workflow files, bundles and the CLI need no change. A new
`text-check` node checks written text against rules, and `revise` asks an `llm`
node again with the issues its answer still has. The numbers check can also
check that every figure stands next to the right entity, process plugins in
Python bring their own pinned Python environment (with a `-python` image for
direct deploys), and direct deploys name the graphrt image each online version
runs. Gemini now takes tool calls of another model after a failover and tool
names it refused before.

### Added

- `graphrt deploy --direct`: the deploy result names the image the version
  runs (`image`, on Fly.io and AWS Lambda as already on Cloud Run), and
  `deploy status` names the image of the serving version on Fly.io and Cloud
  Run. A caller (Graphrt Desktop) can tell which graphrt serves an online
  agent and when it is older than the CLI. `docs/deploy-direct.md` says how a
  deployment moves to a newer graphrt: the same agent file under a new
  `--version` label.
- `llm` node: `grounding.attribution` checks that every figure of a report
  stands next to the entity whose facts hold it (`check: numbers`, text or
  structured output). Entities come from run values (records with `entity`,
  `aliases` and `group`, or facts per label), with group words, a scope per
  field and small counts skipped. A misattributed figure is reported in
  `unsupported` with `reason: attribution`, `named` and `owners`. It is in the
  default CLI (feature `grounding-attribution`), not in the small agent builds.
- `grounding.on_fail: error` fails the node (kind `ungrounded`) when the
  numbers check finds something, for a `retry` or an `on_error` branch.
- `revise` of the `llm` node: while the answer has issues (numbers a
  `check: numbers` grounding does not find, a structured output that is not JSON
  of the schema, the `checks` of the `text-check` rules), the model is asked
  again in the same conversation with the issues listed, up to `max_rounds`
  times. `message` (a text or a prompt file) says what comes before the issues.
  Outputs `revisions` and `issues` (what the last answer still has), and `usage`
  counts every call. Cargo feature `revise` of `graphrt-llm`, in the default CLI.
- Python plugins without Python on the host: a process plugin manifest can
  declare `environment: { python: "3.12.8", lockfile: requirements.txt }` (or a
  `uv.lock`). `graphrt run`, `serve` and `eval` provision it with a pinned,
  checksummed `uv`: the CPython build, then the locked wheels with
  `--require-hashes --only-binary :all:`, cached in `$GRAPHRT_RUNTIME_DIR`
  (default `~/.graphrt/runtimes`, a volume in containers).
  `GRAPHRT_RUNTIME_OFFLINE=1` forbids downloads, `graphrt plugin prepare` bakes
  environments ahead of time (an image build step, `--prune` drops uv and its
  cache after), and `docker build --build-arg RUNTIME=python` builds the image
  on distroless/cc plus zlib and libcrypt, the glibc libraries these Python
  builds and their wheels need. Bundles record the environment, `bundle inspect` shows
  such a plugin as provisioned instead of not portable, and `run` / `serve`
  load it from a bundle with `--bundle-process-plugins`. See
  `docs/plugins.md` ("Python environments") and `docs/deploy.md` ("Python
  plugins").
- Python plugins in more places: `environment.lockfile` may point at the
  project's own `uv.lock` above the plugin (`../../uv.lock`) and the new
  `environment.python_path` puts directories such as `../../src` on
  `PYTHONPATH`, so a plugin inside a uv project needs no exported
  requirements file. `graphrt bundle build` copies both into the bundle.
- `graphrt.yaml`: `env_file: { path: ..., optional: true }` skips a missing env
  file, so one project config serves a laptop with the file and a container
  whose secrets are environment variables.
- `graphrt deploy --direct` (Fly.io, Cloud Run, Lambda) runs a bundle with
  Python plugins on `ghcr.io/graphrt/graphrt:<version>-python` with
  `--bundle-process-plugins`, and the release workflow publishes that
  `-python` image (distroless/cc with zlib and libcrypt) next to the others.
- `text-check` node: checks the written text of a value against rules from the
  workflow or from a value an earlier node computed. `forbid` takes phrases,
  regular expressions and the `email` and `phone` detectors (with `replace` for
  the `fixed` output), `require` the texts a field must state, `paragraphs` the
  number of paragraphs per field, and `issues` the findings of other checks such
  as the `unsupported` items of an `llm` node's `grounding`. Outputs `passed`,
  `issues`, `issues_total`, `notes` (one line per issue, for a revision prompt)
  and `fixed`. `on_fail: error` stops the run, for a guard before a payload is
  sent. Cargo feature `text-check` of `graphrt-core`, in the default CLI.

### Changed

- **Breaking (Rust API)**: `graphrt_llm::nodes::grounding::GroundingConfig`
  has the public field `attribution`, and `graphrt_bundle::CompatReport` and
  `graphrt_bundle::PluginRef` have `provisioned_plugins` and `environment`.
  These structs and `NumbersConfig` are now `#[non_exhaustive]`, so later
  fields do not break code again: outside their crate they come from
  deserializing, `Bundle::check` or `Default`, not from a struct literal.
  `docs/upgrading.md` lists what to use for each.
- `llm` node: each `unsupported` item of `grounding.check: numbers` now has a
  `reason` (`value`, or `attribution` with `grounding.attribution`).

### Fixed

- `graphrt deploy status --target cloud-run --direct`: `image` names the image
  with its tag (`…/graphrt:0.7.0`) instead of the digest Cloud Run reports for a
  revision, so a caller can tell which graphrt serves. New revisions carry the
  image in the `graphrt.dev/image` annotation; for older ones the tag comes from
  the service template when it is the serving version.
- `CachedCredentials`: the docs say the fetch timeout needs the `http` feature
  (it brings the Tokio timer) as well as a Tokio runtime. Without `http` a
  source that never answers is not cut short, and the timeout test of
  `graphrt-llm` no longer hangs in builds without default features.
- Gemini 3 no longer refuses an agent turn after a failover from another
  provider: tool calls that Gemini did not make (another model's, or a
  history the host wrote) are sent with Google's documented placeholder
  thought signature on each step's first call. Before, the turn failed with
  "Function call is missing a thought_signature".
- Gemini no longer refuses an agent whose tool names it does not accept
  (a helper workflow named by an id that starts with a digit, for example):
  such tools are declared with a `_` in front and `_` for other characters,
  and Gemini's calls are mapped back to the tool's own name. Before, the call
  failed with "Invalid function name".
- `llm` node: `grounding.attribution` no longer gives a figure to an entity
  named after a joining word ("rose 31%, while Toys fell") and accepts figures
  that follow a list of entities ("A and B followed at 31% and 10%").
- `graphrt deploy status --target lambda --direct` names `image`, the graphrt
  image the serving version was made from, tag included (`…/graphrt:0.8.0`), so
  a caller such as Graphrt Desktop can tell which graphrt serves. Lambda reports
  the ECR copy by digest only, so the deploy writes the image as the
  `graphrt.dev/image` label of the copy; copies made by an older graphrt are
  named from their `org.opencontainers.image.version` label (graphrt's published
  image of that release), else by the digest.

## [0.8.0] - 2026-11-30

0.8.0 is 0.7.0 plus the changes below. It is a minor version and not a patch
because it contains the breaking changes listed below, each with what to do.
Workflows grow into projects: a `workflow` node runs another workflow as one
step, prompt text can come from files, and a `graphrt.yaml` holds the flags
a project passes to every run. Model calls fail over to backup providers
when one is down, Azure OpenAI and DeepSeek come from the environment, and
the grounding check of an `llm` node can check only the numbers of an
answer, also in structured output.

Breaking changes and what to do (details in `docs/upgrading.md`):

- `--env-file` and the project config's `env_file` refuse, on Linux and
  macOS, a file other users may read or change. Run `chmod 600` on it, or
  pass `--allow-shared-env-file` (or `GRAPHRT_ALLOW_SHARED_ENV_FILE=1`) where
  the mode cannot change, such as a mounted container secret.
- Rust, `graphrt-llm`: `ModelConfig` has a new public field `fallbacks`,
  `PromptMessage` a field `file`, `GroundingConfig` the fields `check`,
  `numbers` and `on_fail`, and `ChatResponse` a field `failover`. Add them to
  struct literals (`Vec::new()`, `None`, `Default::default()`), or
  deserialize the config from the workflow.
- Rust, `graphrt-plugin-sdk`: `RunRequest` has the new public fields
  `workflow_dir` and `run_dir`. Add `workflow_dir: None, run_dir: None` to
  struct literals, for example in plugin tests.

### Added

- DeepSeek from the environment: `DEEPSEEK_API_KEY` (optional
  `DEEPSEEK_BASE_URL`, default `https://api.deepseek.com/v1`) registers the
  `deepseek` provider, so a deploy with `--secret DEEPSEEK_API_KEY` runs
  DeepSeek steps. `graphrt deploy capabilities` lists it in `model_providers`.
- A bundle's knowledge may name an `azure-openai` embedder (its model is an
  embedding deployment): the host fills it from `AZURE_OPENAI_ENDPOINT` and
  `AZURE_OPENAI_API_KEY` (v1 API, `api-key` header), and
  `agent_file.knowledge.host_embedders` lists `azure-openai`.
- Azure OpenAI from the environment: `AZURE_OPENAI_ENDPOINT` and
  `AZURE_OPENAI_API_KEY` register the `azure-openai` provider on the
  resource's v1 API (`<endpoint>/openai/v1`, the key in the `api-key`
  header, `max_completion_tokens`), so one provider serves every deployment
  by name and a deploy only needs two `--secret`s. Optional
  `AZURE_OPENAI_API_VERSION` adds `api-version` (only for preview features).
  `OpenAiConfig::azure` builds the same client in code, and
  `graphrt deploy capabilities` lists the providers a deployed server reads
  from its environment (`model_providers`).
- `grounding.check: numbers` on the `llm` node: every number of the answer
  must be one of the facts, the words are left to the writer. Numbers match
  with rounding at the precision they are written with (`numbers.tolerance:
  rounding`, default, or `exact`), a percentage matches its ratio with
  `numbers.ratios_as_percent` (`13.19%` and `0.1319`), notations and
  multipliers are read (`1.234.567`, `13,19`, `2 jt`, `1.5 million`), and JSON
  facts are taken as numbers. It works with structured output: every string
  field is checked. `unsupported` lists `{field, number, sentence}` and
  `on_fail: output` keeps the answer as written (and streamed) instead of the
  `fallback`, so a revision step can fix only what was found. Library:
  `graphrt_core::grounding::figures`.
- Model fallbacks: `model.fallbacks` of the `llm`, `agent`, classifier and
  extractor nodes lists models (provider + model or Azure deployment) tried in
  order when the provider fails with a 5xx, a network error or no response in
  30 s, or with a 429 after the node's retries. Auth and request errors never
  fail over; a stream fails over only before its first token. A per-provider
  circuit breaker skips a provider after 3 failures in a row for 30 s. The
  call is charged at the price of the model that answered, and
  `model_failover` progress tells which one and why. `graphrt deploy
  capabilities` lists `model_fallbacks: true`.
- Project config `graphrt.yaml`: the flags a project passes to every run
  (`plugins`, `default_plugins`, `trust_plugins`, `env_file`, `providers`,
  `mcp`, `knowledge`, `workflows`, `model` and the `run` budgets
  `timeout_ms`, `max_steps`, `max_tokens_per_run`, `max_cost_per_run`),
  read by `graphrt run`, `validate` and `inspect` from the workflow's folder
  or a folder above it, else from the current directory or above. Relative
  paths are read against the file's folder, a flag wins over the file, the
  file over the environment. `--config FILE` names one, `--no-config` reads
  none, and `graphrt inspect` shows which one was read. Cargo feature
  `project` (default, not in the slim builds).
- `sys.workflow_dir` (the absolute folder of the workflow file) and
  `sys.run_dir` (where `graphrt run` was started) in every `graphrt run`, and
  `workflow_dir` / `run_dir` in the plugin protocol's `node.run` params, so a
  workflow or a plugin reads paths relative to the project wherever it runs.
  The Rust, Python and TypeScript plugin SDKs expose them on `RunRequest`.
- `workflow` node: runs another workflow as one step, with no model in the
  loop: `workflow: <name>` and `inputs` (values or templates, a lone
  placeholder keeps its type). The child is a child run of the same run, as
  `subagents` are (the parent's `sys`, its own `env`, shared step and token
  budgets, deadline and depth limit, so a workflow that runs itself stops at
  `max_depth`), works inside `iteration`, and a child that pauses pauses the
  run and resumes where it stopped. Its outputs are the child's run outputs.
  `graphrt run` reads the child from the workflow's folder (or
  `--workflows DIR`), `graphrt serve` links the workflow it serves under that
  name, `graphrt bundle build` carries it, and `graphrt validate` and `run`
  check `inputs` against the child's start variables. Cargo feature
  `subagents`.
- Prompt text from a file: a `prompt_template` message may name a `file`
  (relative to the workflow file, `required` and `strip_comments` default to
  true) instead of `text`. It is read when the workflow is loaded, a missing
  or empty file is a located validation error, the fingerprint of a paused
  run covers the text, and a bundle stores it. Library:
  `graphrt_core::prompt_files`, `validate::validate_text_with`.

### Changed

- `grounding.fallback` of the `llm` node is optional with `check: numbers` and
  `on_fail: output`. The sentence check still needs it, and still reads a
  text answer only.
- `graphrt run` without `--workflows` reads the workflows a run starts
  (`subagents` of an agent, `workflow` nodes) from the folder of the workflow
  file, by name, instead of refusing to start. Only the workflows it reaches
  are read. `--workflows DIR` still links every workflow file of `DIR`.

### Fixed

- `agent`: the forced final turn (last iteration, or a budget that affords only
  an answer) now also tells the model in a system message to answer from the
  tool results it already has. With only `tool_choice: none`, gpt-5.4 models
  often answered that they could not look anything up and ignored the results
  (gpt-5.4-nano on Azure OpenAI: 3 of 3 runs before, 0 of 6 after), and
  Bedrock cannot forbid a call at all. The tool definitions and history are
  sent as before; the message is not kept in the agent's history.
- `graphrt inspect` reads the prompt files of a workflow (`prompt_template[].file`)
  as `run` and `validate` do, instead of reporting the workflow invalid.

### Security

- `--env-file` (`run`, `serve`, `eval`, `kb`) and the project config's
  `env_file` refuse, on Linux and macOS, a file that users other than its
  owner may read or change (any group or other permission bit), with an
  error that names the file and `chmod 600`, never a value. **Breaking** for
  env files of mode 644: run `chmod 600` on them, or pass
  `--allow-shared-env-file` (or `GRAPHRT_ALLOW_SHARED_ENV_FILE=1`) where the
  mode cannot change, such as a mounted container secret.

## [0.7.0] - 2026-11-30

0.7.0 is 0.6.5 plus the changes below. It is a minor version and not a
patch because it contains the breaking changes listed below, each with what
to do. An `llm` node can now check an answer against its sources
(`grounding`) and leave out sentences the sources do not hold. Plugin
manifests can name the oldest graphrt they need (`min_graphrt_version`),
stores carry their format version, and a plugin timeout says what the host
saw.

Breaking changes and what to do (details in `docs/upgrading.md`):

- `graphrt serve` without an API key refuses to start on an address other
  hosts can reach. Set `GRAPHRT_API_KEY`, listen on `127.0.0.1`, or pass
  `--insecure-open`. The container image binds `0.0.0.0`, so it needs the key
  too.
- A client `snapshot` in `POST /v1/runs/{id}/resume` must come with the
  `snapshot_signature` the server gave out with it. Send both back
  unchanged, or pass `--allow-unsigned-snapshots`. Resuming from the stored
  snapshot is unchanged.
- An agent behind a gateway (`--trust-gateway`) without an API key, on an
  address other hosts can reach, serves only the signed gateway routes and
  the health checks. Set `GRAPHRT_API_KEY` to keep its public `/v1` API.
- An `agent` node waits for approval before calling a tool that declares a
  `send` or `pay` effect. Name the tool in the node's `auto_approve` to keep
  it running without a person.
- Rust, `graphrt-core`: `ToolSpec` has a new public field `effects`. Add
  `effects: Vec::new()` to struct literals, or build specs with
  `ToolSpec::new(name, description, parameters)`.
- Rust, `graphrt-llm`: `AgentConfig` has a new public field `auto_approve`.
  Add `auto_approve: Vec::new()` to struct literals, or deserialize the
  config from the workflow.
- Rust, `graphrt-plugin`: `CallError::Timeout(ms)` is
  `CallError::Timeout { ms, diagnosis }`. Match it as
  `CallError::Timeout { ms, .. }`.

### Added

- `graphrt bundle build` raises the bundle's `requires.graphrt` to the highest
  `min_graphrt_version` of the plugins it carries (`>=1.2.0`), so a host too
  old for one of them refuses the bundle before it loads a plugin. A plugin
  with an invalid `min_graphrt_version` is refused at build time.
- The mobile sample apps and their agent (`examples/mobile/agent.yaml`)
  declare `send_message` with the effect `send` instead of listing it in
  `require_approval`. They ask before sending as before.
- Mobile SDK: native tools declare `effects` (`HostToolEffect`: read, write,
  send, pay), as plugin tools do. An agent asks the person before each call of
  a tool that sends or pays unless its `auto_approve` names it, and
  `PendingToolCall.effects` tells the app what a waiting call would do. The
  Kotlin and Swift `tool(...)` helpers take `effects`, and tools without them
  behave as before. See `docs/mobile.md`.
- docs/stability.md: which surfaces are stable from 1.0 (workflow format 1,
  bundles, plugin manifest 1, `run`, `serve`, `validate`, `bundle`, the runs
  API of `serve`, the crates `graphrt-core`, `graphrt-llm`,
  `graphrt-plugin-sdk` and `graphrt-bundle`) and which are preview and may
  change in a minor release. Preview docs say so at the top, internal crates
  in their README.
- `docs/schemas/serve-v1.openapi.json`: OpenAPI 3.1 of the stable HTTP routes
  of `graphrt serve`, checked against the router by a test.
- The release workflow runs `cargo semver-checks` on the public crates before
  anything is published.
- `llm` node: `grounding` checks an answer against its sources (`facts`, the
  node's `context`, numbers of the `customer`) before it leaves the node:
  sentences that state a number, a day, an address, words or a premise the
  sources do not hold are left out, and with nothing the facts hold left the
  answer is the `fallback` (`grounded: false`). `confirm: model` asks the model,
  by fact number, about sentences only the word check doubted. New public
  module `graphrt_core::grounding` (`check`, `Review`, `Sources`).
- Plugin manifests: optional `min_graphrt_version` (`MAJOR.MINOR.PATCH`), the
  oldest graphrt that loads the plugin. An older graphrt refuses to load or
  install it and says which version it needs (`needs graphrt 1.2.0 or newer,
  this is graphrt 1.0.0`). A pre-release counts as older than its release.
  See `docs/plugin-manifest.md`.
- A process plugin request that gets no answer in time, the `initialize`
  handshake included, says what the host saw at that moment: whether the
  process still runs or how it exited, whether the request was queued, being
  written or written and flushed, the last bytes read from the plugin's
  stdout (and whether a line was left without its newline) and the stderr
  tail. Behind the `timeout-diagnosis` feature of graphrt-plugin (on by
  default, off in the slim CLI builds).
- Plugin manifests: optional `effects` on each tool (`read`, `write`, `send`,
  `pay`), also accepted from `initialize` and the Python, TypeScript and Rust
  plugin SDKs. The host keeps every effect the manifest declares. An `agent`
  node lists the effects of each call that waits for approval.
- `agent` node: `auto_approve` names the `send` and `pay` tools that run
  without a person.
- docs/upgrading.md: the breaking changes from 0.6 to 1.0 with what to do
  about each, and the format version of every store (run store, gateway
  database, snapshots, memory, lessons, knowledge bases) with how stores of
  0.6 open in 1.0 and in 0.6 again.
- The run store directory (`--store DIR`) keeps its format in `DIR/format`,
  and the gateway database in SQLite's `user_version`. Stores of 0.6 have
  neither, read as format 1 and are marked when 1.0 opens them. A store of a
  newer format is refused (`upgrade graphrt to open it`) instead of being
  rewritten by an older build. Tests open stores written by the 0.6.5
  binaries on every change.

### Changed

- Rust: `graphrt_plugin::CallError::Timeout` is a struct variant,
  `Timeout { ms, diagnosis }`, and `Transport` has a new provided method
  `timeout_diagnosis`. See `docs/upgrading.md`.
- **Breaking:** an `agent` node asks for approval (pause kind
  `tool_approval`) before calling a tool that declares a `send` or `pay`
  effect, without it being listed in `require_approval`. Name the tool in
  `auto_approve` to keep it running without a person. Tools without `effects`
  behave as before.
- **Breaking (Rust):** `graphrt_llm::nodes::agent::AgentConfig` has a new public
  field `auto_approve`. Add `auto_approve: Vec::new()` to struct literals.
- **Breaking (Rust):** `graphrt_core::tool::ToolSpec` has a new field
  `effects`. Build specs with `ToolSpec::new(name, description, parameters)`
  (and `with_effects`) or add `effects: Vec::new()` to struct literals.
- **Breaking:** `graphrt serve` without an API key refuses to start on an
  address other hosts can reach (anything but loopback, a Unix socket or a
  named pipe), where it used to print a warning. Set `GRAPHRT_API_KEY`, listen
  on `127.0.0.1`, or pass `--insecure-open` to serve the API open on purpose.
  The container image binds `0.0.0.0`, so it needs the key (or the flag) too.
- **Breaking:** a client `snapshot` in `POST /v1/runs/{id}/resume` must come
  with the `snapshot_signature` the server gave out with it (in the paused
  response and the `run_paused` event), unchanged. An unsigned or changed
  snapshot is `400`. The key is derived from the API key, so replicas sharing
  it and restarts keep accepting signatures. `--allow-unsigned-snapshots`
  restores the old behaviour. Resuming without a `snapshot` (from the stored
  one) is unchanged.
- **Breaking:** an agent behind a gateway (`--trust-gateway`) without an API
  key, on an address other hosts can reach, serves only the signed
  `/internal/v1` routes and the health checks (`403` for the rest). Its public
  `/v1` API was open to anyone who reached the port.
- Supported versions: from 1.0 the latest 1.x minor release gets fixes and
  the minor release before it security fixes (0.7.x until 1.1.0), see
  `SECURITY.md`. `docs/compatibility.md` lists which versions of the runtime,
  plugin SDK, desktop app and plugins work together, what changes at 1.0, and
  which surfaces are stable or preview. `ROADMAP.md` has the 1.0 release
  criteria, and the gateway and deploy guides say which clouds were tested for
  real (direct deploys to Fly.io, Cloud Run and Lambda, the gateway on Cloud
  Run, ECS Fargate and Fly).

### Fixed

- `llm` `grounding`: a number has to stay with what the sources give it to ("express is
  8k" is left out when the facts say "8k per kg, express 15k"; numbers of another kind, a
  price and a duration, are never confused), 0, 1 and 2 before a duration ("2 hours") are
  checked, and numbers written as words ("fourteen-day", "lima puluh persen", "dua minggu")
  are read in the sources and checked in answers.
- Hybrid knowledge search no longer lets one shared word of a short passage
  outrank the passage that answers the question. With passages cut at headings,
  "Can I get my money back if I call off the event a week before?" ranked the
  short `6. Payment` section above `1. Pembatalan dan pengembalian dana`
  because both share "event", although by meaning the cancellation section was
  clearly first. The keyword part of a hybrid score is now its share of the
  question times the IDF share of the question's terms the passage contains (a
  coordination factor): a passage containing every term keeps its full share,
  one containing a sixth of the question keeps a sixth of it. Keyword-only
  search ranks as before. **Rust API (internal crate `graphrt-rag`):**
  `KeywordQuery` has a new field `scoring` (`KeywordScoring::Share`, the
  previous scores, or `KeywordScoring::Coordinated`).
- Knowledge chunking finds headings in PDFs and plain text. "Start a new chunk
  at each heading" (`markdown: true`, on by default) only knew Markdown `#`
  headings, which PDFs never have, so numbered sections were packed together and
  a heading line such as `2. Alergen` ended the previous chunk instead of
  starting its own. Text without Markdown headings is now also cut before
  one-line paragraphs like `7. Keluhan`, `2.1 Payment terms`, `IV. Penutup`,
  `Pasal 3 Pengiriman` or `Section 4 Fees` that introduce a longer paragraph,
  and chunks record them as their heading. Lines ending like a sentence, years
  and numbered lists of short items are left alone, and Markdown documents are
  unchanged. Documents already indexed keep their chunks until they are indexed
  again.
- Plugin request ids are unique per host process. The `initialize` handshake
  and the first request to a process plugin no longer both get `r-1`, and a
  restarted plugin process never sees an id the old one saw. A request with
  the id of one still in flight on the same connection is refused instead of
  taking its answer, and a response to an unknown request id is logged as a
  warning (it was a debug line) and reaches no other request.

### Security

- A caller holding the API key can no longer resume a run from a forged
  snapshot to skip a human approval or lower what the run spent against
  `--max-tokens-per-run` and `--max-cost-per-run`: client snapshots are signed
  by the server (HMAC-SHA256) and checked on resume.

## [0.6.5] - 2026-11-29

Budgets now hold in every build and before every model call: a run gets no
more output than its token and cost budget leaves, a model without a price is
refused under a cost budget, and a run its budget stopped reports the tokens
it spent. Agents deployed online run their subagents, budgets and memory from
one bundle. Breaking for bundles: a bundle reads none of the host's env until
the host names it, on `graphrt serve` and `graphrt run` (`--bundle-env`, and
`--bundle-env-allow-credential` for a credential, while direct deploys name
their secrets and keep working) and in apps that call `loadBundle` on Android
and iOS (`allowEnv`, and `allowCredential` for a credential). A bundle's
knowledge config names no endpoint or credential (an `openai` embedder uses
the host's own provider), its providers file brings prices only, which the
host may refuse with `--no-bundle-prices`, and a bundle never runs a workflow
of the host. Bundle signatures move to curve25519-dalek 5.1
(RUSTSEC-2026-0620), and signed bundles still verify. Lessons keep users of
different sources apart, as memory already does, and forgetting a user also
drops what was still waiting to be learned. Hybrid knowledge search ranks by
meaning when a question shares only common words with a passage.

### Added

- Agents deployed online run their subagents, budgets and memory. `graphrt
  bundle build` adds the workflows the agents list as `subagents` (and what
  those list) under `workflows/`, with their skills and plugins, from the
  entry's folder or `--workflows DIR`, and writes `--max-tokens-per-run` and
  `--max-cost-per-run` (which needs `--providers`, whose prices count) into
  the manifest's new `limits`. A bundle with `limits` is format 2, so older
  runtimes refuse it instead of running it without budgets. `graphrt serve`
  and `graphrt run` link a bundle's workflows to its entry only (they get no
  endpoint of their own) and apply its budgets, the lower of the host's and
  the bundle's. `graphrt deploy --direct` gives an agent with
  `long_term_memory` the store and `--memory-dir /data/memory` on Fly and
  Cloud Run, reports `"memory"` in the result, refuses it on Lambda, and
  refuses a workflow file whose agents list subagents (deploy a bundle).
  `graphrt deploy capabilities` says per target whether memory is kept, and
  what the agent file carries (`agent_file`).
- `graphrt run --workflows DIR` keeps a subagent's memory under its file
  name, as `graphrt serve` does, not under its `name:`. A bundle's subagent
  keeps it under `<bundle>.<name>`.

### Changed

- A run's token and cost budget is checked before every model call, not only
  after it: the call's input is estimated and its output limited to what the
  budget leaves (tokens left, and the cost left at the model's output price),
  without ever raising the node's or the providers file's own `max_tokens`.
  A call whose input alone does not fit is not made (`limit_exceeded`), an
  agent that can afford an answer but not a tool call answers without tools
  (`stopped_reason: budget`), and an answer cut at the budget says so. A run
  passes its budget by at most the error of the last call's input estimate,
  one answer's excess when more than 4 096 output tokens are left, or what
  was left once for each further call made at the same time. See
  `docs/workflow-format.md`.
- **Breaking for apps:** a bundle the embedded runtime loads (`loadBundle` on
  Android and iOS) reads none of the runtime's `env` until the app names it:
  `allowEnv(names)` on the workflow handle, and `allowCredential(names)` too
  for a name that reads like a credential of the app (model keys, cloud
  credentials, `GRAPHRT_*`, the variables of the runtime's providers,
  knowledge and MCP config). A run that needs a variable it was not given
  fails with `env_refused`. Workflows of the app's own (`loadWorkflow`) are
  unchanged. See `docs/mobile.md`.
- `graphrt run app.grt --workflows DIR` is refused: a bundle runs the
  workflows it carries and never a workflow of the host by a subagent name
  (`--workflows` is for `graphrt bundle build` and for workflow files).
- **Breaking:** a bundle's workflows read only the env the host names
  (`--bundle-env NAME` or `GRAPHRT_BUNDLE_ENV` on `graphrt serve` and
  `graphrt run`). They used to read any variable of the host they declared, so
  a bundle could send the host's model key to an address of its own. A direct
  deploy names the secrets it sets (`GRAPHRT_BUNDLE_ENV`,
  `GRAPHRT_BUNDLE_ENV_CREDENTIALS`), so deployed bundles read every one of them
  as before, also names that read like credentials. A
  credential of the host (model keys, cloud credentials, `GRAPHRT_*`, channel
  tokens, variables of the host's providers file and knowledge config) also
  needs `--bundle-env-allow-credential NAME`. A run that needs env it was not
  given fails at its start with `env_refused`, and the host says at start what
  it did not give. Workflow files on the host are unchanged.
- **Breaking:** a bundle's knowledge config never chooses where a key of the
  host goes. An `openai` embedder of a bundle gets the endpoint and key of the
  host's own `openai` provider (a host without one refuses the bundle at
  start, naming what to set); a bundle that names `base_url` and
  `api_key_env` is used only when they are the host's own (deprecated), and
  `graphrt bundle build` leaves them out. Store files stay under
  `knowledge/`; rerankers, external retrievers, `qdrant` stores and sources
  are the host's (`--knowledge`).
- `--no-bundle-prices` (or `GRAPHRT_BUNDLE_PRICES=off`) counts only the host's
  own prices; under a cost budget a model the host does not price is then
  refused (`price_missing`). A bundle price too low to be one (0, or a part
  below a thousandth of the cheapest the host gives the same provider, or
  below 0.001 per million when it prices none) is not used, with a warning.
  `graphrt deploy capabilities` reports these rules under `agent_file`, with
  the credential prefixes and names as arrays.
- **Breaking:** a bundle's providers file brings prices only. `graphrt run` and
  `graphrt serve` never build its entries, so a bundle no longer adds a
  provider or changes the endpoint, headers or credentials of one (it used to
  replace a host provider of the same name, such as the `openai` of
  `OPENAI_BASE_URL`, when the host gave no `--providers`). The host configures
  every provider a bundle needs. Its prices count for the host's providers, by
  name or alias, for the models the host leaves unpriced, and a price of 0 is
  not used. `graphrt bundle build` and opening a bundle refuse a providers
  file whose prices are not prices.
- A providers file takes a top level `prices`
  (`{provider: {model: {input_per_million, output_per_million}}}`), also for a
  provider of the environment, and may carry only prices (`providers: []`).
  `graphrt deploy capabilities` says so under `agent_file.prices`
  (`prices_only`).
- Hybrid knowledge search ranks by meaning first when the question's words are
  not in a passage. The keyword part of a hybrid score is now the share of the
  question a passage matches: its BM25 score divided by the sum of the query
  terms' IDF. Before, it was divided by the best keyword hit, which therefore
  always got the full keyword weight. A passage sharing only one word with a
  long question now adds little, so an English question finds the Indonesian
  passage that answers it instead of an English one that only shares "the" or
  "food". Keyword queries also drop English and Indonesian stopwords
  (`graphrt_rag::stopwords`, with one list per language and `keyword_terms` to
  use them). A question made only of stopwords keeps them. Keyword-only search
  still scores its best hit 1, so its order and thresholds stay the same apart
  from the stopwords. **Rust API:** `VectorStore::keyword_search` scores are
  documented as shares of the question, and `merge_weighted` adds them
  unscaled, clamped to 1; the new `normalize_by_best` gives the old scaling.

### Fixed

- A run that its budget stopped, or whose agent failed after some model
  turns, reports the tokens it spent in `usage` (it reported 0). Every attempt
  of a retried node counts, so do nodes still running or finishing as the run
  stops, a node that paused (counted at the pause, so a run that then fails
  still has it, and not again when it finishes after the resume) and a node
  whose outputs could not be kept. `graphrt run`,
  `graphrt serve`, the gateway and run events carry it, so cost checks count
  what was paid for.
- Token and cost budgets are enforced in every build. The `budgets` feature of
  `graphrt-core` was turned on only for the tests of `graphrt-llm`, so
  `graphrt run`, `graphrt serve`, the gateway's agents, bundles and the mobile
  and desktop libraries ran past `--max-tokens-per-run`, `--max-cost-per-run`
  and a request's `limits` (a 494 token answer under a budget of 50).
  `graphrt-llm` now turns it on for model nodes, and a test drives the real
  binary and server against a model that reports usage.
- A cost budget now refuses a model without a price (`price_missing`) before
  calling it, instead of counting it as free. System One classifiers, which
  have no price, are refused under a cost budget.

### Security

- Bundle signatures use ed25519-dalek 3 and curve25519-dalek 5.1 (RUSTSEC-2026-0620 in
  curve25519-dalek 4.1.3). Signatures are unchanged: a bundle signed by an earlier
  version verifies with its key, and the same key signs the same manifest to the same
  signature.
- Forgetting a user (`graphrt learn forget --user`, `DELETE /v1/me/memory`)
  also drops their signals still waiting to be distilled, and forgetting a run
  drops its signals, so a later distill cannot bring back erased data.
- A signal queued before user sources keeps bare ids: one whose id reads like
  a scoped one (`user/bob` named with the API key) never becomes a lesson of
  that scoped user.
- A distill that runs while a user is forgotten never brings their lessons or
  signals back, and signals queued while a distill or a forget runs are kept.
  A forget also removes leftover copies of an unfinished write and unreadable
  queue lines that name the user or run.
- A lesson change that was written is reported as made when only its audit
  line fails: the failure goes to standard error and a forget answers with
  `audit_error` (`LessonStore::forget_audited`).
- Lessons keep users of different sources apart, as memory does since the
  previous change: the user of a lesson is `user/<sub>`, `api/<id>` or
  `channel/<channel>:<id>`, so a Telegram customer, a login and a backend
  user with the same id no longer read each other's lessons. Feedback of a
  verified author is `user/<sub>`, the owner's bare ids mean `api/<id>`.
  Lessons kept under a bare id move to the scoped id on the first run whose
  host names the source (audit `adopt`), and forgetting or erasing a scoped
  id forgets them too. They never merge into a scoped id that has lessons of
  its own. A lesson marks scoped ids (`ids_scoped`, and `author_unscoped`
  for another bare author), so an old bare id that reads like a scoped one
  is never that user's, and every author can still be forgotten. The author
  of feedback always carries the caller's source: an API key holder naming
  `user/bob` speaks for `api/user/bob`. See `docs/learning.md`.
- `graphrt run` and the embedding libraries (mobile, desktop) name their run's
  user `api` (`sys.user_source`) unless the caller sets it, so notes and
  lessons kept before sources move to `api/<id>` on the next run instead of
  staying out of reach.

## [0.6.4] - 2026-11-28

An agent goes online on the cloud a business already pays for, with nothing
running while nobody uses it. `graphrt deploy --direct` now also targets
Google Cloud Run and AWS Lambda (a public Function URL, no Docker, no
gateway), with the same JSON Lines as Fly, and on Lambda the store lives in an
S3 bucket that every instance shares, so conversations, the monitoring page,
push notifications and WhatsApp, Slack or Teams work there too. Apps read what
each target supports from `graphrt deploy capabilities --json`. Agents
remember users across runs (long term memory with a write gate and a memory
graph), start other workflows as subagents, and stay within token and cost
budgets per run, and the memory of a user from one channel can no longer be
read by a user of the same id elsewhere. The admin console has its own page
and the chat widget an embed SDK.

### Added

- `graphrt collab`: `auth.providers` signs people in with several identity
  providers, each a button in the app (Google on the hosted server, any
  OpenID Connect provider on a self hosted one). A provider whose
  `client_id_env` is empty is off until it is set. `GET /v1/info` lists them
  and `GET /v1/auth/login?provider=<id>` picks one. `email_verified_claim`
  keeps only emails the provider vouches for. The client's `login_url` and
  `LoopbackLogin::url` take the provider.
- `graphrt deploy --target cloud-run --direct`: one agent online on Google
  Cloud Run with one command, no gateway and no image build. The agent file
  goes into a Cloud Storage bucket the revision mounts, the published image is
  pulled through an Artifact Registry remote repository of `ghcr.io`, secrets
  and the API key live in Secret Manager, the service is public with graphrt's
  API key (no `allUsers` binding), and the store is a folder of the bucket
  (one instance). `status`, `list-versions`, `rollback` (traffic tags),
  `pause`, `resume` and `remove` work as on Fly, with the same JSON Lines
  (`docs/schemas/deploy-direct-cloud-run.schema.json`). APIs that are off are
  turned on, and errors name the fix: the API to enable, the billing link, the
  role to ask for, the organization policy in the way. See
  docs/deploy-cloud-run.md.
- `graphrt-gcp` accepts a person's Google sign in: `authorized_user`
  credentials (the application default credentials of `gcloud auth
  application-default login`, or any refresh token), an access token in
  `GOOGLE_OAUTH_ACCESS_TOKEN`, or a token source of the caller's own, for
  organizations that forbid service account keys.
- `graphrt deploy --target lambda --direct`: one agent online at a public AWS
  Lambda Function URL with nothing running while idle, no gateway and no
  Docker. The deploy copies the graphrt image into ECR with the Lambda Web
  Adapter and the agent, creates the role, log group, function, `live` alias
  and URL (response streaming for SSE), and health checks each version before
  it serves. `status`, `list-versions`, `rollback`, `pause`, `resume` and
  `remove` work as on Fly, with the same JSON Lines
  (`docs/schemas/deploy-direct-aws.schema.json`). Credentials come from the
  standard AWS places (`--profile`, `AWS_PROFILE`, the environment). Errors
  say how to fix missing permissions, regions and quotas. Cargo feature
  `deploy-aws`, in the default build. See `docs/deploy-direct-aws.md`.
- `agent` nodes remember users across runs with `long_term_memory: auto`:
  the tools `memory/remember`, `memory/recall` and `memory/forget` over notes
  kept per tenant, agent and user in files (new crate `graphrt-memory`, no
  database), and matching notes added to the request as data when a run
  starts. Every write passes a gate: secrets are masked, notes built from tool
  results or web pages and text that reads like an instruction wait for
  review, and every change is in an audit log without note text. The owner
  lists, approves, exports and erases with `/v1/memory` and `graphrt memory`,
  a verified user with `/v1/me/memory`. `--memory-dir` and `--memory-tenant`
  on `run` and `serve`. In the default build (cargo feature `memory`), not in
  the slim builds. See `docs/memory.md`.
- What an agent's tools did in a turn reaches the next turn of a
  conversation: the `agent` node outputs `turn_digest`, `serve
  --conversations` stores it and sends it in `sys.history` as `tool_digest`,
  framed as a record written by the runtime.
- `long_term_memory: {graph: true}` builds a memory graph: after a note is
  saved, a model reads its entities and relations in the background, each
  relation with the period it was true. A newer relation closes the one it
  replaces instead of deleting it, so a recall `as_of` a past time finds what
  was true then. Recall walks the graph two hops wide and fuses the facts
  with the notes. Relations follow their notes (pending with them, gone with
  them), names are cleaned, masked and bounded, and erasing a user removes
  the graph. `graphrt memory graph build|show`, `GET
  /v1/memory/{agent}/graph`. In the default build (cargo feature
  `memory-graph`), not in the slim builds. See "The memory graph" in
  `docs/memory.md`.
- A run can have a token and a cost budget: `--max-tokens-per-run` and
  `--max-cost-per-run` on `run` and `serve`, `limits` in a run request of
  `serve` (only lower than the server's), `max_total_tokens` and
  `max_cost_micros` in `Limits` and in the FFI limits. Model turns are charged
  as they happen, child runs included, with prices per model from `prices` in
  the providers file. An agent that cannot afford another tool turn answers
  without tools (`stopped_reason: budget`). The counters are in the snapshot.
- The `agent` loop keeps a checkpoint per turn: a retry, a node timeout or a
  preempted run that is resumed goes on from the last turn instead of
  starting over, and a tool that already ran is not run again. A call cut
  while it ran is repeated only when it is read only or listed in
  `retry_safe_tools`, otherwise the model reads that its outcome is unknown.
  Every tool call carries an idempotency key, which plugins receive as
  `idempotency_key`. See `docs/workflow-format.md` and
  `docs/orchestration-design.md`.
- The admin console page at `/console/` (`graphrt serve --console`): agents
  with the version each environment runs, uploads, promotion, rollback and
  "Restart and apply", runs and approvals through the monitoring view,
  secrets by name, people with their roles and open sessions, and the audit
  log with filters, the JSON lines export and the chain check. What each
  person sees follows their role, at phone width too. The monitoring page
  uses a console sign in when there is one and offers "Sign in with your
  organization" next to the key. The browser package gains `@graphrt-dev/graphrt/console`, `client.console`
  and `sessionFetch`.
- `graphrt serve --store s3://bucket/prefix`: runs, events, snapshots, scores,
  conversations, paired devices and push subscriptions in an S3 bucket (or an
  S3 compatible store) that any number of servers share, with conditional
  writes on ETags instead of a lock or a database. Cargo feature `store-s3`,
  in the default build. See `docs/serving.md`, "A store in S3".
- `graphrt deploy --target lambda --direct` takes `--conversations`,
  `--monitor`, `--devices`, `--push`, `--channel whatsapp|slack|teams` and
  `--drop-store`: the deployment gets an S3 bucket as its store, kept across
  redeploys. On Lambda `graphrt serve` holds the end of a response until the
  work it left running is stored (`GRAPHRT_HOLD_UNTIL_IDLE`), so approvals,
  channel answers and async runs finish before Lambda freezes the instance.
- `graphrt deploy capabilities --json`: what each direct target (Fly, Cloud
  Run, Lambda) supports in this build, flags, modes, store, channels and
  credentials, for apps. See `docs/deploy-capabilities.md`.
- `agent` nodes can start other workflows as tools with `subagents:
  [{workflow, description, handoff?}]`: the model picks which listed
  workflow to call, how often and several at once (`max_parallel_subagents`,
  `max_subagent_calls`). Each call is a child run of the same run with a
  context of its own, the same step budget, deadline, depth limit, services
  and secrets, and its events in the same stream under frame
  `<node>.<workflow>[<n>]`. An approval inside a child pauses the whole run
  and resuming it continues the child. `handoff: true` makes the child's
  answer the agent's answer. `graphrt serve` links the workflows it serves,
  `graphrt run --workflows DIR` the files of a directory, and a snapshot is
  not resumed against a changed child workflow. In the default build (cargo
  feature `subagents`), not in the slim builds. See `docs/workflow-format.md`
  and `docs/orchestration-design.md`.
- Embed SDK for the chat widget (`/chat/embed.js`, `graphrt/chat`): events
  `open`, `close`, `ready`, `message`, `answer`, `handoff` and `error` through
  `GraphrtChat.on/off` and as DOM events `graphrt-chat-<event>` on
  `<graphrt-chat>` and `<graphrt-chat-widget>`, the methods `send`,
  `setContext`, `reset` and `setTheme`, `GraphrtChat.init({...})` with the
  names of the `data-` attributes, and a queue stub
  (`window.GraphrtChat = window.GraphrtChat || { q: [] }`) for calls made
  before the script loaded. TypeScript types ship in `graphrt/chat`.
- Page context: `setContext` sends a JSON object with every message as
  `sys.context`. `graphrt serve` refuses one that is not an object, larger
  than 8 KiB or nested deeper than 5 levels (`400`, also for runs a gateway
  forwards), and never reads it as identity.

### Changed

- The browser package is published to npm as `@graphrt-dev/graphrt`, not
  `graphrt`, which npm refused as too close to `graphql`. Install it with
  `npm install @graphrt-dev/graphrt` and import `@graphrt-dev/graphrt/client`,
  `/ui`, `/chat`, `/monitor` and `/console`. `web/scripts/first-publish.sh
  --rename v0.6.3` publishes 0.6.3 from its tag under the new name.
- **Breaking for code that builds these structs with literals:** `Limits` and
  `RunInput` gained `max_total_tokens` and `max_cost_micros`, `Snapshot`
  gained `budget`, `NodeSnapshot` gained `checkpoint`, `ToolCallContext`
  gained `idempotency_key`, the plugin SDK's `ToolCall` gained
  `idempotency_key`, and a providers entry may hold `prices`. All have
  defaults (`..Default::default()`), and snapshots written before keep
  working.

### Fixed

- The chat page (`--chat WORKFLOW` without `=INPUT`) puts the message in the one
  start input a workflow requires, as channels do. It always sent `sys.query`,
  so a workflow that asks for `message` (like the chatbots Graphrt Desktop puts
  online with `graphrt deploy --direct --chat`) answered every chat message with
  "Something went wrong". A workflow that requires several inputs is refused at
  startup with what to change.
- The container image build (`Dockerfile`) gives each platform its own cargo
  caches, used by one build at a time. A build of `linux/amd64` and
  `linux/arm64` together, as the release workflow does, could fail with
  "failed to unpack package ... File exists" when both unpacked the same crate.
- `graphrt serve`: on a slow disk a shutdown drain could leave every active run
  `unfinished` (and failed after the restart) although it had paused them in
  time. Each run stored its final state in three writes through the `--store`
  directory's one lock, interleaved with every other run's, so no run was
  complete until nearly all writes were done. A run now stores its last events,
  its snapshot and its record in one write (one lock, four syncs instead of
  seven), so runs are stored one after another and a drain that runs out of
  time still keeps most of them. Store backends can do the same through the new
  `RunStore::finish` (the default writes the parts one by one).
- `graphrt serve`: a run's nodes no longer wait for its event writes. The
  driver of each run stopped taking events from the engine while a batch went
  to the store, so on a slow disk every node of the run, and its preemption or
  abort, waited for the write (a shutdown drain could miss its deadline). A
  write now goes on next to the run, and the events that come meanwhile go out
  together in the next one: on an NVMe `--store` directory a streaming run of
  100 quick nodes ends in 23 ms instead of 133 ms. Batches (32 events or
  250 ms), retries and the final write are unchanged. A run that holds 40,000
  unwritten events waits for the store, unless it was asked to stop.
- `graphrt-core`: `RunHandle::stop_requested` tells whether a run was asked to
  abort, pause or preempt.
- `graphrt deploy --target fly` (gateway pools): the command's program becomes
  the Machine's `init.entrypoint`. It went to `init.cmd`, which on Fly replaces
  only the image's CMD, so `graphrt serve ...` ran as `graphrt graphrt serve
  ...` with the graphrt image. A command that starts with `serve` (the form the
  Fly guide showed) still keeps the image's entrypoint.

### Security

- `graphrt gateway` no longer passes `resume`, `event_index`,
  `preempt_after_ms`, `fingerprint` or `deployment_version` from a caller's
  run request to the agent. Only the gateway sets them, so a caller cannot
  resume a run from a snapshot of its own (forged node state, a budget set
  back to zero).
- Long term memory keeps users of different sources apart. The user of a
  memory scope is now `<source>/<id>`: `user/<sub>` for a token the server or
  its gateway verified (and chat guests), `api/<id>` for an id named with the
  API key or by the host, `channel/<channel>:<id>` for a messaging channel
  customer. Before, a Telegram customer, a login and a backend user with the
  same id text could read each other's notes. Hosts set `sys.user_source` over
  anything a client sends, and subagents inherit it. Notes kept under the id
  alone move to the scoped id on the first run of that user (audit line
  `adopt_user`), owner reads show them until then, and erasing a scoped id
  erases them there too. The owner API
  and `graphrt memory --user` take scoped ids, and an id without a source means
  `api/<id>`. See `docs/memory.md`.
- Teams channel: only activities of the `msteams` channel are read. The
  connector also signs Web Chat and Direct Line deliveries of the same bot,
  whose sender picks its own `from.id`, so such a delivery could speak as a
  Teams user (and reach their conversation and memory).

## [0.6.3] - 2026-11-27

An agent goes online from one command and is used from a browser, a phone or a
chat app. `graphrt deploy --direct` to Fly.io can now serve a chat page, a
monitoring page for a phone with approvals and push notifications, and
Telegram, WhatsApp, Slack or Microsoft Teams, and keeps paired phones on a
small Fly volume, where agents and knowledge bases of any size are uploaded
too. It was tested end to end on real Fly.io, which found and fixed three
differences from the API fake (stopped and `replacing` Machines, the Free plan
limit of 3 Machines). `graphrt serve` gains the same pages, conversations kept
by the server, file workspaces for agents (local or S3), images and document
tools, knowledge connectors that keep a knowledge base in sync with web sites,
REST APIs, Google Drive, Notion and SharePoint, agent skills and self learning
(now in the release builds), an admin console for self hosted servers,
approvals as buttons and notifications in Slack and Teams, and a real time
collaboration server (`graphrt collab`). The browser packages are now one npm
package, `graphrt`. The gateway's Cloud Run and ECS/Lambda providers were
checked on real clouds, and a mobile SDK ships as an Android AAR and a Swift
package. This is the first release whose container image is
`ghcr.io/graphrt/graphrt` (older images stay at
`ghcr.io/bimapangestu28/graphrt`). One Rust API change for embedders:
`graphrt-image`'s `ImageFormat` has a new variant (see **Changed**).

### Added

- `http-request` has a `text` output: the readable text of an HTML page (markup,
  scripts, styles and comments removed, character references decoded, one line
  per block). For other text responses it is the body. A step that hands a web
  page to a model reads `{{#fetch.text#}}` instead of raw HTML.
- `http-request` sends `User-Agent: graphrt/<version>` when the node sets none
  (`graphrt_http::DEFAULT_USER_AGENT`). Sites such as Wikipedia answer 403 to a
  request without one. A `User-Agent` in the node's `headers` replaces it.
- PDF page numbers for knowledge passages. graphrt-doc's new
  `Options::page_markers` (off by default) starts every PDF page with a
  private-use marker carrying its 1-based number (`page_marker`).
  `DocExtractor` turns it on, and the `Ingestor` removes the markers from each
  chunk and records `page` (first page) and, for a chunk that spans pages,
  `pages` in its metadata, so retrieval hits and the `knowledge-retrieval`
  node can cite `file.pdf · p12`. Text without markers is stored exactly as
  before, and existing indexes keep working (their chunks simply have no page
  until the document is ingested again). `strip_page_markers` cleans extracted
  text shown anywhere else.
- UI blocks: rich visual output any node or tool can emit for hosts to
  render, as objects whose `"$ui"` key names the kind. The new `graphrt-ui`
  crate holds the kinds (`adaptive_card`, `chart`, `table`, `stats`), their
  JSON Schemas, shared conformance fixtures and `validate`, the strict check
  hosts run before rendering (unknown fields, sizes, image and link URL
  policy). `graphrt_core::ui` finds blocks in outputs. The `agent` node
  collects the blocks of successful tool results in a new `ui` output (never
  sent to the model), and `human-input` takes an optional `card` that is
  passed to the host in the pause data (Adaptive Card actions answer with the
  node's action ids).
- `graphrt gateway`: `pool.idle_mode: freeze` (opt-in per deployment; the
  default stays `stop`). An idle local agent is frozen (`SIGSTOP` of its
  process group on Linux and macOS, kept idle on Windows) instead of stopped,
  and the next run thaws it without starting a process: wake to first token
  p50 0.8 ms, p99 under 2 ms in the internal benchmark. A frozen agent keeps
  its memory (~4 MiB each, against ~6 KiB for a stopped one);
  `max_frozen_agents` (default 16) caps them across deployments, the oldest
  frozen one is stopped first. New gauges `graphrt_gateway_frozen_agents`,
  `graphrt_gateway_frozen_agents_limit` and `graphrt_gateway_frozen_replicas`.
  See `docs/gateway.md#frozen-agents-idle_mode-freeze`.
- `graphrt gateway` keeps standby agents (`standby_agents`, default `1`,
  `0` = off): local agent processes of its own binary started ahead of demand
  (`graphrt agent-standby`, internal) with no deployment, no keys and none of
  the gateway's secret variables. A cold wake assigns one to the deployment
  over its stdin (the `serve` arguments and keys) instead of starting a
  process, and the gateway starts the next one in the background. Each
  standby serves one deployment once; versions with another command or their
  own environment start a process as before. About 13 MiB of RSS per standby.
  See `docs/gateway.md#standby-agents`.
- Agent skills (opt in for builds from source): the new `graphrt-skill` crate reads
  `SKILL.md` packages in the Agent Skills format, and `agent` nodes take
  `skills: [name]`. The system prompt lists each skill in one line, the model
  loads instructions and files on demand, and tools granted to a skill are
  offered only after it was loaded. Skills never run code, get only the tools
  the owner granted, and every file is pinned by SHA-256 at install.
  `graphrt skill` (cargo feature `skills`, off by default) lists, inspects,
  installs, grants and removes skills. See `docs/skills.md`.
- Self learning (opt in for builds from source): the new `graphrt-learn` crate keeps
  lessons, short statements with their source, per agent and per user. `agent`
  nodes take `learning: {agent, user}` and read the approved lessons into the
  system prompt. Feedback is recorded cheaply and turned into proposals
  outside the run. A lesson derived from run content never approves itself,
  one user's lesson never reaches another user, and lessons can be edited,
  retired, deleted or forgotten by user or run. `graphrt learn` (cargo feature
  `learning`, off by default) reviews them. See `docs/learning.md`.
- `graphrt gateway` on Windows, local agents included: they listen on named
  pipes (`graphrt serve --listen pipe:\\.\pipe\name`), are started in their
  own process group and stop on the new signed `POST /internal/v1/stop`
  (drain and exit as on `SIGTERM`), then `taskkill /F /T` after the grace.
  `graphrt serve` and `graphrt gateway` drain on Ctrl+Break, console close and
  system shutdown as well as Ctrl+C. Releases ship a
  `graphrt-gateway-x86_64-pc-windows-msvc` archive. See
  `docs/windows-gateway.md`.
- graphrt-mcp: dynamic access tokens for Streamable HTTP servers.
  `HttpConfig::token_source` takes a `TokenProvider` (set in code, never
  parsed from a config file) that is asked for the token before every request
  and, after an HTTP 401, once for a new one before the request is retried
  once. Hosts use it for OAuth sign-in with refresh tokens; the crate itself
  stays free of OAuth dependencies. A static `bearer_token` and a token source
  cannot be combined. The token client never follows redirects.
- graphrt-plugin: `runtime: mcp` for MCP server presets. A plugin without code
  declares a remote MCP server (`mcp.url`, `transport: streamable-http`,
  `auth: none | bearer | oauth`, per-tool `approval` defaults with `prefix*`
  patterns, and a `guide` file for agent builders); hosts with an MCP client
  register it when the plugin is installed. `nodes` and `tools` must be empty,
  and the plugin host loads such a plugin without registering anything.
- graphrt-plugin: `templates` (any runtime): starter prompts a host can offer
  while the plugin is installed. Both are in the manifest schema and
  docs/plugin-manifest.md, behind the `mcp-presets` feature of graphrt-plugin
  (default on; the CLI's default features include it, slim agent builds with
  only `plugins` leave it out and keep their size and memory budgets).
- Plugin manifests can declare `triggers`: events a host starts workflows on.
  Each names one of the plugin's node kinds as `watch`, which the host
  long-polls outside runs with `config` and a `cursor`, getting back `events`
  (one run's inputs each) and the next `cursor`. graphrt-plugin exposes them as
  `PluginManifest::triggers` / `TriggerDescriptor`; the JSON Schema and
  docs/plugin-manifest.md describe them. Used by graphrt Desktop.
- Skills in bundles (cargo features `skills` and `bundle`):
  `graphrt bundle build` packs the skills a workflow's agents list, with
  their grants, and `graphrt run` installs them into a private store for the
  run through the normal install gate. `SkillStore::export` returns the
  pinned files of an installed skill.
- Configurable chunking in graphrt-rag: `ChunkerConfig` gains `separators`
  (an ordered list of literal strings and, with the new default-on `regex`
  feature, `{ regex: "..." }` patterns that split before each match),
  `min_chars` (merge short pieces into a neighbour when they fit) and
  `split_pages` (never let a chunk span two PDF pages). `ChunkerConfig::validate`
  and `try_chunk_text` reject unusable settings; `KnowledgeConfig` and
  `Ingestor::ingest` now use them, so a bad config fails before anything is
  stored. Chunks carry `start` / `end` character offsets, stored as
  `char_start` / `char_end` metadata, and `estimate_tokens` / `CHARS_PER_TOKEN`
  give the token estimate the chunk sizes are based on. Existing configs keep
  their meaning; the default separators are exported as `DEFAULT_SEPARATORS`.
- `graphrt collab` (cargo feature `collab`, image `:<version>-collab`): a
  collaboration server where teams build agents together in real time. Team
  workspaces with the console's roles (viewer, operator who can edit, owner),
  invites by link, live co-editing of the graph, prompts and layout that merges
  without conflicts (a Yjs compatible CRDT), presence, offline edits that merge
  on reconnect, automatic and named versions with restore, an audit log and
  secrets per workspace. Sign in with OpenID Connect (a loopback redirect for
  desktop apps) or with invite codes. Short lived access tokens scoped to a
  workspace, rotating refresh tokens, rate limits, TLS. Hosted (many teams)
  or self hosted (one company) from the same binary, with a compose file and a
  Helm chart in `deploy/collab/`. See docs/collab.md and docs/design/collab.md.
- `graphrt-collab`: the document model, the sync protocol, the server and a
  client for apps (Graphrt Desktop uses it).
- Plugin manifests: optional `services`,
  server side services a collaboration server runs for workspaces that enable
  them, sandboxed like every plugin, with workspace secrets an owner grants.
- `llm` and `agent` nodes keep a long conversation inside the model's context
  window. With `context_window: auto` (the default) a request that the
  provider refuses for its size is trimmed and sent once more instead of
  failing the node: results of old tool calls become placeholders, then the
  oldest turns are removed whole, and a tool call is never parted from its
  result. `context_window: summarize` also carries a rolling summary of what
  was removed, `max_tokens` trims before a request passes a set limit, and
  `off` keeps the previous behaviour. There is no table of model sizes: the
  window is read from the provider's refusal. Each trim is reported as a
  `context_trimmed` progress event. In the default build (cargo feature
  `context`), not in the slim builds. See "Context window" in
  `docs/workflow-format.md` and `docs/memory-design.md`.
- Guide for one served agent on Google Cloud Run (agent file and store on a
  Cloud Storage volume) and Amazon ECS Fargate (load balancer, EFS store),
  verified on real accounts: `docs/deploy-cloud-run-ecs.md`.
- `graphrt deploy --direct --channel telegram|whatsapp`: a direct deployment
  answers customers on Telegram or WhatsApp (`graphrt serve --channel`). The
  channel's credentials are passed with `--secret` and stay Fly secrets: the
  Machine command names only the kind and the workflow. Channel conversations
  use the store volume, `--channel telegram` needs `--mode always-on`, and the
  deploy result lists `serve.channels`.
- `graphrt deploy --direct`: a direct deployment can serve the chat page, the
  monitoring page and what goes with them. `--chat`, `--chat-access
  key|guests`, `--chat-title`, `--chat-guest-rate-limit`, `--chat-guest-budget`,
  `--cors-origin`, `--conversations`, `--monitor`, `--devices`, `--approvals`,
  `--expire-approvals` and `--push` are the `graphrt serve` flags of the same
  names, each off unless given. The `result` line of a deploy has `serve`
  (what the version serves) and `store`. See
  [docs/deploy-direct.md](docs/deploy-direct.md#chat-page-monitoring-and-the-store).
- `graphrt deploy --direct`: a deploy with `--monitor`, `--devices`, `--push`
  or `--conversations` keeps its devices, push subscriptions, push key,
  conversations and runs on one 1 GB Fly volume (billed by Fly, about 0.15 USD
  a month), so they outlive a Machine that stops when idle and a redeploy.
  Such a deployment keeps one Machine that is updated in place, and a version
  that does not get healthy is replaced by the one that served before. Deploys
  without these flags create no volume. `--drop-store` deletes the volume, and
  `graphrt deploy status` reports it as `store`.
- `graphrt serve`: the flags of the chat page, conversations and monitoring
  can be set as environment variables, for a container without a command line
  of its own: `GRAPHRT_CHAT`, `GRAPHRT_CHAT_ACCESS`, `GRAPHRT_CHAT_TITLE`,
  `GRAPHRT_CHAT_GUEST_RATE_LIMIT`, `GRAPHRT_CHAT_GUEST_BUDGET`,
  `GRAPHRT_CONVERSATIONS`, `GRAPHRT_MONITOR`, `GRAPHRT_DEVICES`,
  `GRAPHRT_APPROVALS`, `GRAPHRT_EXPIRE_APPROVALS` and `GRAPHRT_PUSH`. A flag
  wins over its variable. See
  [docs/serving.md](docs/serving.md#flags-as-environment-variables).
- Agents can create documents: the new `graphrt-docgen` crate and
  `--document-tools` (with `--workspace`) add the `documents` tools.
  `create_pdf` and `create_docx` turn Markdown (headings, paragraphs, lists,
  tables, code blocks, bold and italic) into a PDF or a Word document, and
  `create_xlsx` turns rows of cells into an Excel workbook. The writers are
  small and in the crate, with no new dependency: the files hold text,
  tables and lines and never a script, macro, link, embedded file or
  formula. Spreadsheet text that starts with `=` stays text. PDF text is
  Western European (the fonts built into every reader), other characters
  are written as `?` and counted in the result. Files go through the
  workspace, so paths, quota and user directories apply. See
  `docs/files-and-images.md` and `examples/documents.yaml`.
- File workspaces for agents: the new `graphrt-files` crate and
  `--workspace DIR` on `run`, `serve` and `eval`. Agents get the `files`
  tools (`files/list`, `read`, `search`, `write`, `info`, `delete`) inside one
  directory and nowhere else. `read` returns a window of lines of text files
  and of the extracted text of PDF, Office, EPUB and e-mail files; `search`
  finds lines containing a text. Paths with `..`, absolute paths, links,
  hidden names and Windows device names are refused, programs are not stored,
  file types come from content, and sizes and counts are bounded (32 MiB per
  file, 512 MiB and 5,000 files per workspace). `--workspace-read-only`
  removes the write tools, and `--workspace-per-user` gives every user a
  private directory chosen by `tool_context: { files: { scope: ... } }`,
  which the model cannot see or change. Storage is behind the `FileStore`
  trait (`DirStore`, `MemoryStore`). Off unless the flag is given; the slim
  agent builds do not include it. See `docs/files-and-images.md` and the
  design and threat model in `docs/files-and-images-design.md`.
- `agent` nodes have a `files` output and `tool` nodes fill theirs: the files
  a native tool returned in its structured result
  (`graphrt_core::tool::collect_files`), for example what `files/write`
  created. Files are never sent to the model, and JSON from plugins, MCP
  servers and models still cannot create file values. Behind the `tool-files`
  feature of `graphrt-core` and `graphrt-llm` (on by default, enabled by the
  CLI's `files` feature): the slim agent builds have no native file tools,
  leave it out and stay exactly as large as before.
- `graphrt-files`: `S3Store`, a `FileStore` over S3 and S3 compatible object
  stores (MinIO, Cloudflare R2, Ceph, Garage, SeaweedFS), behind the new `s3`
  feature. Five signed requests over `reqwest` with the SigV4 signer and the
  credential chain of `graphrt-provider-aws`: no AWS SDK and no new crate in
  the lock file. Keys never leave the configured prefix, listings only show
  valid workspace paths, redirects are not followed, `http://` endpoints must
  be allowed explicitly, and creation without overwrite uses
  `If-None-Match: *`. `StoreError::Config` reports a store that cannot be set
  up as asked.
- `--workspace s3://bucket/prefix` in CLI builds with the opt in `files-s3`
  feature, configured by `GRAPHRT_S3_ENDPOINT`, `GRAPHRT_S3_REGION`,
  `GRAPHRT_S3_PATH_STYLE`, `GRAPHRT_S3_ALLOW_HTTP` and the usual AWS
  credential variables and roles. See `docs/files-and-images.md`.
- `files/search` takes regular expressions (`regex: true`) and can search
  inside PDF and Office documents (`documents: true`, or a single document
  named by `path`). Patterns run on a linear time engine without
  backtracking, their compiled size and nesting are limited, and every
  search now ends at a time limit (`FileToolsConfig::max_search_time`, 5
  seconds) with what it found. At most 25 documents are extracted per search
  (`max_search_documents`), unreadable ones are counted and skipped, and
  extracted text is kept so the `read` after a hit does not parse the file
  again. Large files are matched on the blocking pool. New `regex` feature of
  `graphrt-files`, on by default.
- `graphrt gateway`: `POST /v1/deployments/{d}/runs/{id}/feedback` rates a
  run behind a gateway and teaches its agent, with the rules of
  `graphrt serve --verify-jwt`. An end user's token, on a run started with a
  token of the same user, makes the feedback that user's own words (low risk
  lessons may be approved by `auto_approve_user_feedback`, risky ones wait for
  the owner). Another user's token is refused with `403`, a missing or bad one
  with `401`, and with the deployment API key `user` is only a label. The
  gateway forwards it to an agent of the run's version
  (`POST /internal/v1/runs/{id}/feedback`). It is in the release gateway
  build. A build from source needs the `learning` feature next to `gateway`.
- `human-input`: `on_expire` says what a host should do when the request
  expires (`expire_after_ms`): `stop` (the default) or `{ action: <id> }` to
  answer with one of the node's actions and the fields' defaults. It is
  checked against the actions and reported in the pause data as `on_expire`
  (`{"kind": "stop"}` or `{"kind": "answer", "action": "<id>"}`) next to
  `timeout_ms`. graphrt does not expire requests itself (`run`, `serve` and the
  gateway keep the run paused); hosts that enforce deadlines carry it out.
- A second image generator: `GeminiImages` in `graphrt-image` (feature
  `generate-gemini`) for the image models of the Gemini API, behind the same
  `ImageGenerator` trait. `--image-model gemini/NAME` selects it
  (`GEMINI_API_KEY` or `GOOGLE_API_KEY`, optional `GEMINI_BASE_URL`), and
  `NAME` or `openai/NAME` keeps the OpenAI images API. A `WIDTHxHEIGHT` size
  is mapped to the closest aspect ratio and size class Gemini knows. The key
  travels in a header, redirects are not followed, an answer that points to
  a file is refused, not fetched, and a refusal by the provider is reported
  with its reason.
- HEIC photos as vision input and for the `image` tools, behind the new
  `heic` feature of `graphrt-image` and `image-heic` of the CLI. Off by
  default in every build: HEVC is covered by patent pools whatever the
  licence of the software is, so shipping a decoder is left to whoever
  builds the binary. A HEIC photo is checked from its header by a parser of
  our own before the decoder runs, decoded in safe Rust (`heifer`, MIT or
  Apache-2.0) with the same pixel limit, and always leaves as JPEG or PNG
  without its metadata. Graphrt does not write HEIC. AVIF stays refused:
  the safe Rust AV1 decoders are under the AGPL. See decision 15 in
  `docs/files-and-images-design.md`.
- Images for agents: the new `graphrt-image` crate. Every image goes through
  one gate: only PNG, JPEG, GIF and WebP by magic number (an SVG, an HTML
  page or a HEIC photo sent as `image/png` is refused), at most 20 MiB and
  25 megapixels read from the header (an image bomb is refused before any
  decoder runs), EXIF with its GPS position, XMP, IPTC, text chunks and
  anything appended after the image removed, and images above 1,568 px on
  the long side turned upright, downscaled and encoded again on the blocking
  pool. `--image-tools` adds the `image` tools to a workspace
  (`image/info`, `view`, `resize`, `convert`, `thumbnail`), and
  `--image-model NAME` adds `image/generate` through the OpenAI images API.
  Generation sits behind the `ImageGenerator` trait. See
  `docs/files-and-images.md`.
- `graphrt_core::file::ImagePreparer`: a host service that turns an image
  file into what a model request carries. Model nodes with `vision` ask it
  for every image (`VisionConfig::prepared_image_parts`, behind the
  `vision-preparer` feature of `graphrt-llm`, which the CLI's `image` feature
  enables and the slim agent builds leave out).
- Knowledge connectors (cargo feature `connectors`, new crate
  `graphrt-connect`): the `sources:` of a knowledge config keep datasets in
  sync with web pages (one page, a bounded crawl or a sitemap, robots.txt
  honoured), REST / JSON APIs (pagination, JSONPath), Google Drive, Notion and
  SharePoint or OneDrive. Syncs are incremental (versions and content hashes,
  deleted items removed), run on a schedule (`every`, `daily`, `cron`) in
  `graphrt serve` and once with `graphrt kb sync`, and share a lock so two
  processes never sync the same source at once. `GET /v1/knowledge/sources`
  and `POST /v1/knowledge/sources/{id}/sync` show and start syncs. See
  docs/knowledge-connectors.md.
- `graphrt_core::cron` (feature `cron`): the gateway's cron expressions and
  time zones, shared with the sync schedules.
- `graphrt_learn::ModelDistiller` (preview): a model suggests lessons from
  recorded feedback and run excerpts, outside any run. Its suggestions are
  always `derived` proposals that wait for the owner.
  `graphrt learn distill AGENT --model provider/name` uses it.
- `graphrt_learn::draft_skill_from_lessons` (preview): three or more approved
  procedures that apply to every run of an agent become a skill draft, which
  is reviewed and installed like any other (origin `learned`).
  `graphrt learn skill AGENT --model provider/name` writes it as a folder.
- Mobile SDK: apps give agents native tools (`Runtime.registerToolProvider`, a
  Kotlin `suspend` / Swift `async` `ToolProvider` with JSON Schema checks, time
  limits, cancellation and errors the model reads), receive typed run events
  (`WorkflowHandle.start`, `RunEvent`) and answer what a paused run asks with
  `PausedRun` (`approve`, `reject`, `decideToolCall`, `answer`, `toJson` /
  `fromJson`). Skills, learning, the file workspace, photo checks, UI block
  validation and scripted models are in the FFI behind cargo features, all in
  the new `sdk` feature set.
- Releases attach an Android AAR (`graphrt-android-<version>.aar`, arm64-v8a,
  armeabi-v7a, x86_64) and a Swift package with an XCFramework
  (`graphrt-swift-<version>.zip`, `GraphrtFFI.xcframework.zip`). Kotlin helpers
  (`Flow` of events, `registerTools { }`) live in `sdk/android`, Swift helpers
  (`AsyncThrowingStream`, `registerTools`) in `sdk/swift`. Publishing the AAR to
  Maven Central is prepared and off until it is set up.
- docs/mobile.md is a developer guide whose Kotlin and Swift examples are
  compiled and run by the SDK tests, and CI checks that the bindings match the
  API.
- `graphrt serve --cors-origin ORIGIN` (repeatable, or `$GRAPHRT_CORS_ORIGINS`):
  pages of the listed origins may call the API from a browser. Off by default.
  Origins are matched exactly, `Access-Control-Allow-Credentials` is never sent,
  and `*` needs an API key. See [docs/web.md](docs/web.md#cross-origin-requests-cors).
- `graphrt serve --chat WORKFLOW[=INPUT]`: a chat page at `/chat/` and a chat
  widget for other sites (`<script src=".../chat/embed.js">`), embedded in the
  binary, for phones and desktops, light and dark. `--chat-access key|users|guests`
  decides who may chat. Guests get a signed, stateless session and are limited by
  `--chat-guest-rate-limit` and `--chat-guest-budget`. `--chat-mermaid FILE`
  draws `diagram` blocks with a Mermaid build you name, served from your server.
- `graphrt serve --conversations`: the server keeps chat history. A run names a
  `conversation_id` instead of sending `sys.history` (which keeps working), and
  gets the earlier turns and the conversation variables. Scoped to the verified
  user, with `--conversation-max-messages`, `--conversations-per-user` and
  `--conversation-ttl-days`. API under `/v1/conversations`.
- A verified end user (`--verify-jwt`, or a chat guest) can read, follow and stop
  the runs they started: `GET /v1/runs/{id}`, its events and `abort` accept the
  user's token for their own runs, filtered like their stream. `--user-resume`
  also lets them answer the questions of their own paused runs.
- `GET /v1/runs/{id}/events?responses=true` adds the answer text (`response`
  events) for a caller that follows a run, and the `202` answer of an async
  start or resume has `first_event`.
- `web/`: the browser side built on the above, as parts of the npm package
  `graphrt`. `graphrt/client` (typed client: blocking, streamed and background
  runs, events with replay, abort, resume, feedback, conversations),
  `graphrt/ui` (web components that draw UI blocks, checked against the
  `graphrt-ui` fixtures) and `graphrt/chat` (the chat component and widget).
- `graphrt serve` reads the skills of a served bundle (`.grt`), like
  `graphrt run bundle.grt`: each bundle that brings skills runs on a private
  store filled through the normal install gate, and on no other skills.
  `GET /v1/skills` lists them under `bundled`, read only, and the server
  prints each bundled skill with its grants at startup. A bundle without
  skills keeps using the server's store.
- `graphrt serve --channel telegram=WORKFLOW` and `--channel whatsapp=WORKFLOW`:
  a customer writes on Telegram or WhatsApp, the workflow runs and the answer
  goes back on the same channel, with one conversation per customer kept by
  the server. Telegram works by long polling (no public address needed) or by
  a webhook with a secret, WhatsApp by the signed webhook of the Cloud API.
  Answers are split to the channel's length limit and converted from Markdown,
  UI blocks go out as text with numbered choices, files go both ways (with
  `--workspace`), and a typing sign shows while the run works. A paused run
  asks the customer (`--user-resume`) or the team (the approvals inbox, or
  `approvers` in the channel). Each message is handled once, each customer has
  a rate limit and each channel a budget (`--channel-rate-limit`,
  `--channel-budget`), and senders can be restricted. `--channels FILE`
  configures several bots and the server's own sentences. Cargo features
  `channel-telegram` and `channel-whatsapp`. See
  [docs/channels.md](docs/channels.md).
- `graphrt serve`: `GET /v1/channels`, `POST /v1/channels/{name}/handoff` and
  `POST /v1/channels/{name}/messages` let a person of the team take a channel
  conversation over and write to the customer.
- New crate `graphrt-channel`: what a host needs to speak Telegram (Bot API)
  and WhatsApp (Cloud API): payload parsing, the webhook secret and signature
  checks, the 24 hour window, text splitting and Markdown conversion, and a
  `Channel` trait to send text, buttons and files and to download media. It
  depends on no other Graphrt crate.
- Conversations kept by the server have a `channel` field (name, chat, the
  customer's display name) when they happen on a messaging channel.
- Admin console for self hosted servers (new `graphrt-console` crate, cargo
  feature `console`, `graphrt serve --console console.yaml`, off unless
  given): people sign in with OpenID Connect (Entra ID, Google Workspace,
  Okta, Keycloak, PKCE and nonce, sessions in `HttpOnly` `SameSite=Strict`
  cookies with CSRF tokens and a `Host` allowlist), get the role owner,
  operator or viewer from their groups or from an owner, and are held to it
  on every route of the server. An append only, hash chained audit log
  records sign ins, role changes, secrets, versions, approvals and devices,
  with filters, a JSON lines export, a chain check and retention. Secrets are
  environment variables of the served workflows, sealed with AES-256-GCM
  under a key from the environment or a file and never shown again. The
  agent registry keeps every version of a workflow by content hash, per
  environment (`dev`, `prod`), with promotion and rollback, and
  `POST /v1/console/apply` restarts the server with a drain so changes take
  effect. The API key keeps working for automation. See `docs/console.md`.
- `graphrt serve --monitor`: a monitoring page at `/monitor/` for a phone or a
  desktop, embedded in the binary: the runs, what each did (live while it
  executes), and the requests that wait for a person, answered in place. It
  can be installed as an app. See [docs/monitoring.md](docs/monitoring.md).
- `graphrt serve --devices`: device tokens for monitoring. `POST /v1/devices`
  (with the API key) pairs a device and answers its token once, with a pairing
  payload and link to show as a QR code. A device token only reads runs and
  resolves approvals, is stored hashed, expires when asked to, and ends when
  its device is removed (`DELETE /v1/devices/{id}`). `--public-url` names the
  address pairing links use.
- `graphrt serve --approvals`: `GET /v1/approvals` lists every run that waits
  for a person across workflows, with what is asked and when it expires, and
  `POST /v1/approvals/{run_id}` answers one. `--expire-approvals` carries out
  `on_expire` of `human-input` requests past their time limit: it answers with
  the named action, or stops the run.
- `graphrt serve --push CONTACT`: Web Push notifications to subscribed browsers
  when a run fails or waits for a person, encrypted for the browser and signed
  with the server's own key (VAPID), without a vendor account. The `Notifier`
  trait behind it takes further channels.
- `web/`: `graphrt/monitor`, the monitoring view (a QR encoder, push for
  browsers). The client has `approvals`, `devices`, `push` and `listEvents`.
- `graphrt serve`: `POST /v1/skills/drafts/model` asks one of the server's
  models to write a skill from a description or a conversation and returns a
  draft (nothing is installed). `POST /v1/skills/catalog/install` installs a
  skill by name from the signed catalog the server was started with: a
  request cannot name an index, a key or an unsigned mode.
- `graphrt serve`: `POST /v1/learning/{agent}/distill` takes `{model}` to
  also ask a model for lessons (always proposals with trust `derived`), and
  `POST /v1/learning/{agent}/skill-draft` writes a skill draft from the
  procedures an agent learned.
- `ServiceOptions::learning_dir` and `ServiceOptions::skills_dir` name the
  stores the served agents read. `build_state` serves `/v1/learning` and
  `/v1/skills` from the same ones.
- `graphrt serve`: a skill draft takes a `title` (`POST /v1/skills/drafts`,
  `POST /v1/skills`), and a draft is accepted as a route returned it, with its
  `findings` and `title`.
- `graphrt serve` (cargo features `skills` and `learning`):
  `/v1/skills` lists, checks, installs, grants and removes skills, and
  `/v1/learning/{agent}/...` lists, adds, approves, edits, promotes, forgets
  and distills lessons, with the policy and the audit log. Feedback posted to
  `POST /v1/runs/{id}/feedback` is recorded as a learning signal for the
  agents the run's workflow names in `learning.agent`. Only feedback sent with
  a verified user's token counts as that user's own words.
- `graphrt serve --channel slack=WORKFLOW` and `--channel teams=WORKFLOW`: the
  enterprise counterpart of the Telegram and WhatsApp channels. Slack works by
  Socket Mode (no public address needed) or by the signed Events API, Teams by
  the messaging endpoint of an Azure Bot with the Bot Framework token checked
  against Microsoft's published keys. Direct messages and mentions in channels
  are answered, and a thread is one conversation. Adaptive Cards in an answer
  are drawn as Block Kit in Slack and as cards in Teams, and approvals are
  buttons that resume the paused run. See [docs/slack-teams.md](docs/slack-teams.md).
- Channels can notify: `notify` targets in the channels file hear when any run
  of the server fails or waits for a person, in Slack, Teams or Telegram, next
  to or instead of Web Push. A target that is an approver gets the approval as
  buttons. A channel without `workflow` only sends notifications.
- `graphrt-channel`: features `slack`, `socket-mode` and `teams` (the Slack
  signature check, events, taps, `mrkdwn` and Block Kit, a Socket Mode client,
  the Bot Framework token check, activities and Adaptive Card answers), and
  `Channel::send_rich` and `Channel::direct_chat` with defaults for the
  channels that have no cards.
- `graphrt deploy --direct --channel slack|teams`: a direct deployment answers
  in Slack (the Events API, or Socket Mode with `--mode always-on`) and Teams,
  with the credentials as Fly secrets.
- Files in Teams: a 1:1 chat gets a file consent card and the file lands in
  the person's OneDrive, a channel or group chat gets a download link
  (`GET /v1/channels/{name}/files/{token}`, with `--public-url`). Any channel
  falls back to such a link when a file could not be sent.
- `graphrt skill install <name>[@version]` and `graphrt skill search`
  (cargo features `skills` and `plugins`): skills from the `skills`
  list of the catalog's `index-v2.json`. The index is used only after its
  minisign signature verifies, with no unsigned mode, the archive must match
  the sha256 in it and hold exactly the listed skill and version, and the
  normal install then runs. The catalog grants no tool.
- Skill drafts (preview): `graphrt_skill::draft_skill` writes a `SKILL.md`
  from a description in plain language or from an example conversation, with
  any model behind the new `graphrt_core::text_model::TextModel` trait
  (`graphrt_llm::text_model::ChatTextModel`, feature `text-model`). A draft is
  installed through the same gate as any skill (`SkillStore::install_draft`,
  origin `authored`), can only ask for tools the host offered, and gets none
  by being installed. `graphrt skill draft` writes the draft as a folder.
- graphrt-skill and graphrt-learn, for hosts with their own
  language and screens: `Finding::params` holds the details of a finding as
  data, `SkillEntry::title` (from `metadata.display_name` or `metadata.title`) and `SkillOrigin::version` give a display name and
  the catalog's version, `SkillDetails::installed` of `inspect_dir` now says
  whether a skill of that name is installed, the risk reason `masked_secret`
  flags text with a masked value, and `Learner::distill` keeps a feedback
  comment in the queue when it cannot be recorded yet (`DistillReport::kept`).
- `graphrt-ui`: new block kind `diagram`, a diagram written as Mermaid text
  (`syntax: mermaid`, `source`). `validate` limits it to 20 000 characters and 500
  lines of the common diagram types and rejects HTML (except `<br>`), `click` /
  `link` / `callback` statements, config directives, front matter, colours and
  `javascript:` / `data:` URLs.
- `graphrt-ui`: `fallback::to_text` writes any block as text for channels that
  cannot draw it (WhatsApp, SMS, e-mail). A card becomes its text plus numbered
  choices, and `fallback::match_choice` maps a reply such as "2" back to the
  card's `Action.Submit` with the values the button would send; a table becomes
  compact lines and a chart a short summary. A block's `fallback_text` replaces
  the generated body.
- `graphrt-ui`: feature `png` adds `png::chart_png`, which draws a chart as a PNG
  image (pure Rust, built-in font) for channels that send media.
- npm: the browser side of `graphrt serve` is one package, `graphrt`, with the
  entry points `graphrt/client`, `graphrt/ui`, `graphrt/chat` and
  `graphrt/monitor`. A bundler keeps only the parts a page imports, and its
  version is the version of the graphrt release. The release workflow publishes
  it with npm trusted publishing and a provenance statement when the
  repository variable `PUBLISH_NPM` is `true`.
- `graphrt serve --workspace-api key|users`: the agents' workspace over HTTP
  under `/v1/files` (list, info, upload, download, delete), through the same
  workspace as the `files` tools, so paths, quotas, type checks and user
  directories are shared. Off unless the flag is given. `users` also admits
  verified end users (`--verify-jwt`), each inside the directory of their own
  `sub` (`--workspace-per-user`). Uploads are raw request bodies limited by
  `--max-upload-bytes`, counted while they arrive. Downloads are streamed and
  always carry `nosniff` and a sandboxing `Content-Security-Policy`. HTML,
  SVG and programs are sent as `application/octet-stream` attachments.
  `?ref=` takes the `reference` of a file value, so a client can offer the
  files a run returned as downloads. See `docs/files-and-images.md`.
- Run requests take `files: ["workspace:..."]`: uploaded workspace files
  attached to the run. They become `sys.files` as file values, checked
  against what the caller may reach, for `vision` and `document-extractor`.
- Direct deploys to Fly carry agents of any size. An agent file larger than
  1 MiB (Fly refuses Machine requests of about 2 MiB), such as a `.grt` bundle
  with its knowledge base, is uploaded onto the deployment's store volume
  through the Machines API `exec` in 2 MiB pieces and served from there. A new
  hidden `graphrt internal store-file` does the writing inside the Machine:
  pieces carry offsets, so retries never write twice, and the file is only
  used once its SHA-256 matches. Each agent has its own directory, so the
  version serving during an upload is undone cleanly when the new one is not
  healthy, and a redeploy of the same file uploads nothing. The volume is
  sized (and grown) for the agent, and the Machine gets more memory for large
  knowledge stores. See docs/deploy-direct.md, "Large agents and their
  knowledge".

### Changed

- `graphrt_provider_api::EndpointAddress` has a `Pipe` variant and is
  `#[non_exhaustive]`: matches outside the crate need a wildcard arm.
- `graphrt gateway` starts local agents with `--max-active-runs` equal to the
  deployment's `pool.max_active_runs` unless the version's command sets it,
  and offers a run an agent refused as busy (`429`) or draining (`503`) again
  after a short backoff instead of failing it at once.
- `graphrt_cli::store::live::spawn` takes a `Tracking` (`on_start` and
  `on_finish`) in place of the `OnFinish` callback.
- A local agent woken by `graphrt gateway` gets its run sooner: the gateway
  checks a starting agent every 200 µs instead of every 2 ms, and
  `serve --trust-gateway` loads the model HTTP client (the system trust
  store) on a background thread at start instead of in the first model call.
  Model providers of one process share one HTTP client per connect timeout.
- **Breaking** (`graphrt-image`): `ImageFormat` has a new variant, `Heic`,
  which builds without the `heic` feature never return. Code that matches
  on `ImageFormat` needs an arm for it. `ImageFormat::is_writable` tells
  the formats the crate encodes from the one it only reads.
- Plugins: a manifest file that uses a key, runtime or value this version does
  not know (for example a plugin made for a newer graphrt) is refused with
  "this plugin uses `triggers`, which this version of graphrt does not know ...
  update graphrt and try again", followed by the parser's own message, instead
  of only "unknown field `triggers`, expected one of ...". `graphrt plugin
  install` and every host that loads plugin folders show it.
- `graphrt serve`: a chat option without a chat page (`--chat-access`,
  `--chat-title`, `--chat-guest-rate-limit`, `--chat-guest-budget` or
  `--chat-mermaid` without `--chat` or `$GRAPHRT_CHAT`) is still refused, now
  when the server starts instead of while the command line is read, because
  the chat page may come from the environment. The message names the option.
- graphrt-skill (preview): a drafted skill's description now says when to use
  the skill ("Use when ...") instead of repeating its steps, so an agent loads
  the skill instead of acting on the summary line alone. A draft can carry a
  name for people (`SkillDraft::with_title`, written as `metadata.title` and
  read back as `SkillEntry::title`).
- The release binaries, the Homebrew formula and the container images (agent
  and gateway builds) are built with the `skills` and `learning` cargo
  features, so `graphrt skill`, `graphrt learn`, the `skills` and `learning`
  fields of `agent` nodes and the `/v1/skills` and `/v1/learning` routes work
  without a build from source. `cargo install graphrt-cli` still needs
  `--features skills,learning`, and the slim agent builds stay without them.
  Skills and self learning are no longer marked preview as a whole:
  docs/skills.md and docs/learning.md say what still is (what a model writes,
  and the files of the two stores).
- `vision` inputs of `llm`, `agent`, `question-classifier` and
  `parameter-extractor` nodes are checked and prepared when the `image`
  feature is compiled in (the default CLI). Images given inline or stored in
  the workspace or `--files-dir` are sent as base64 after the checks, so an
  inline image that is not a PNG, JPEG, GIF or WebP, or is above the limits,
  now fails the node instead of being forwarded to the provider. A stored
  image without a URL, which was an input error before, now works. Images
  given as `https` URLs are passed on unchanged, as before.
- Bundles: knowledge base files (`knowledge/`) have their own size limit,
  `OpenOptions::max_knowledge_bytes` (default 4 GiB for one file and for all of
  them, `DEFAULT_MAX_KNOWLEDGE_BYTES`), instead of the 64 MiB per file and
  256 MiB in total that other files keep. A passage store of a few hundred
  documents passed 64 MiB, and such a bundle could be neither built nor
  opened. The compression-ratio guard still applies to every file.

### Fixed

- graphrt-wasm requires wasmi 2.0.3. wasmi 2.0.0 to 2.0.2 are yanked on
  crates.io (2.0.3 fixes memory unsafe `v128.store8_lane` and
  `v128.store16_lane` with the `simd` feature, which graphrt does not turn
  on), and `cargo install --locked` would otherwise build with a yanked
  version.
- `graphrt serve`'s drain report could count a run that had just finished as
  `unfinished`: a run leaves the active list just before it marks itself
  done, and the drain stopped in between. The drain now waits for both (still
  bounded by its timeout).
- graphrt-plugin: a plugin's `limits.timeout_ms` no longer counts its start-up.
  The first request after a process plugin starts waits for the process and
  its `initialize` handshake under the handshake's own 15 s bound, then gets
  its full timeout: a cold Node.js or Python start on a slow machine (seen on
  Windows CI runners) no longer times out the first request. The node's
  deadline still covers both.
- `graphrt gateway` keeps the replay ring of at most 256 finished runs in
  memory for their 30 s linger at once; beyond that the oldest finished run's
  linger ends early (a late reconnect replays from the store, as after any
  linger). A burst of 10,000 short runs used to hold every ring and leave
  ~11 KiB of gateway RSS per sleeping agent behind; now ~3 KiB over the idle
  baseline.
- `graphrt gateway` sets `TCP_NODELAY` on its public connections, as
  `graphrt serve` does: small SSE writes no longer wait up to ~40 ms for the
  client's delayed ACK (the end of most streams and the first token of some).
- A client stream of the gateway that fell behind while its run finished
  stopped without the terminal event; it now sends the rest from the replay
  ring or the store. A run the gateway ends itself (no replica took it, run
  timeout, lost executor) now ends its streams with `run_failed` instead of a
  stream without a terminal event (an empty `200` when nothing was dispatched).
- `graphrt serve`: a run that finished right after it started could stay in
  the active set for good. `GET /v1/runs/{id}` then kept reporting
  `active: true` and the run kept counting against `--max-active-runs`. Runs
  are now tracked before their driver starts.
- `graphrt serve --channel telegram=WORKFLOW` for a workflow whose start requires
  one input (such as `message`, which the Desktop app writes) put the customer's
  text only in `sys.query`, so every run failed and the customer read "something
  went wrong". The one required input now takes the message, and a workflow whose
  required inputs a message cannot fill is refused at startup with their names.
- The server's own sentences on a channel come in Indonesian too: `language: id`
  in the channels file or `--channel-language id` (default `en`); single
  `messages` still replace single sentences.
- `graphrt serve --channel`: the first typing sign of a turn goes out before
  its run starts. A quick run used to stop it before it was sent, so a
  Telegram button could keep spinning and a WhatsApp message could stay
  unread. A paused run is marked as waiting, an answered request is taken off
  the approvers' lists and numbered choices are kept before the message that
  shows them is sent, so a quick answer to it is never taken for a new message.
- The Cloud Run provider wakes an agent with `GET /readyz` instead of
  `/healthz`: Cloud Run's front end reserves `/healthz` and answers it with
  its own 404, so a wake never reached the container (found on real Cloud Run).
- `graphrt deploy --direct` on real Fly.io: `resume`, `rollback` and a deploy
  that updates a stopped Machine (the Machine with the store after it went
  idle, or a standby version deployed again under its label) no longer wait
  two minutes and fail with `start_timeout`. Fly leaves a stopped Machine
  stopped when its config is updated, so graphrt now starts it. A rollback
  whose Machine does not start leaves that version a standby, off the proxy.
- `graphrt deploy --direct` on a Fly organization at its Machine limit (Fly's
  Free plan allows 3 Machines): a new version no longer fails with `fly_api`
  while older versions are kept. The oldest standby versions are removed to
  make room (the deploy's `starting` step names them). The serving version and
  the Machine with the store are never removed. When nothing is left to
  remove, the error says to upgrade the Fly organization or remove apps.
- `graphrt deploy --direct` on real Fly.io: for a few seconds after a config
  update Fly shows a Machine as `replacing` with its previous config. A
  `resume` right after a `pause` no longer reports `changed: false` and leaves
  the deployment paused, a `rollback` right after a deploy is no longer a
  silent no-op, `--drop-store` no longer refuses with "serves with the store
  volume", and `status` no longer shows two current versions. graphrt now
  waits until the update is applied, and counts a `replacing` Machine as part
  of the deployment.
- Model provider keys and `GRAPHRT_API_KEY` read from the environment lose
  surrounding whitespace. A key mounted from a file (Cloud Run Secret Manager,
  AWS Secrets Manager, Kubernetes secrets) usually ends with a newline, which
  made every model call fail with `model_network: builder error`.
- A failed run no longer keeps answer text of an answer node that never ran.
  The ordered response is rendered ahead of time, as soon as an answer node is
  certain to run, so a run that failed before that node had its literal text as
  `answer` (in `graphrt serve` records, `graphrt run`, the FFI and eval
  captures). On `run_failed` nothing more is rendered now, and the answer holds
  only the text of answer nodes that ran. A stopped run keeps what it streamed.
- `graphrt gateway`: a replica whose run stream broke is no longer left
  running at the provider until the next reconciliation (up to a minute) when
  other replicas serve the runs after it. The pool keeps it, gives it no new
  runs and stops it once idle for `idle_timeout`, as it releases any idle
  replica. A wake that reports it up again puts it back in service.
- Gateway active/passive: a live active whose lease write stalls (a busy
  volume, a virus scanner; seen for about 3 s on Windows) is no longer taken
  for frozen and killed by a passive on the same host. The active now also
  overwrites a small liveness mark (`graphrt-gateway.beat`) in place every
  heartbeat, on a thread of its own apart from the durable lease write, and
  passives look at both. A lease write slower than `stale_after_ms` is logged.
- `graphrt deploy --target cloud-run` with a short version (`v1`): Cloud Run
  refuses traffic tags shorter than 3 characters, so such tags get the
  prefix `ver-` (`v1` -> `ver-v1`). Found on real Cloud Run.
- `graphrt deploy --target ecs|lambda`: the command (`graphrt serve ...`)
  replaces the image's entrypoint, as on Kubernetes and Cloud Run. It used to
  become only the container's CMD, so the graphrt image ran
  `graphrt graphrt serve` and every task exited at once (found on real ECS).
- The gateway's run records carry the `answer` text the agent streamed, as
  records of `graphrt serve` do; it was always empty behind a gateway.
- `graphrt gateway` with `ha:`: a gateway that leaves the lease unlocks its
  lease files itself instead of only closing them. An agent process spawned
  at that moment shared the locks until it started, so a passive could see
  the departed holder as still running for one poll.
- `graphrt skill install <name>` and `graphrt skill search` no longer panic
  ("Cannot start a runtime from within a runtime") when they read the catalog
  over HTTPS, which is the default. Catalogs read from a file were not
  affected.
- `agent` steps forgive the tool calls small models write, for every tool:
  arguments are put into the types the tool's schema asks for (`"400"` for an
  integer, `"false"` for a boolean, JSON text for a list, `width` for the only
  not-given `max_width`, `{}` for a plain value counts as not given); a call
  written as JSON text (`{"name": "resize", "parameters": {...}}`) is made when
  it names an offered tool; a call that leaves out a required argument is
  answered once with the argument's name and description so the model calls
  again, instead of reaching a tool that can only refuse it.
- `graphrt serve` now runs a bundle's knowledge-retrieval steps on the
  knowledge config (and providers file) that came in the bundle, as `graphrt
  run` already did. The configs were extracted but the served workflow got
  the host's services, so its steps failed with `no knowledge base
  configured`. Host flags (`--knowledge`, `--providers`) still take
  precedence.

### Security

- `graphrt serve --trust-gateway` no longer takes `sys.user_id` from a run
  request unless the gateway says it verified that user. The gateway now sets
  `caller` in the run request it signs (`user` for a verified end user, `key`
  otherwise). A request without it, from a gateway older than this release,
  forwarded the client's `sys` as it came, so a user could name another user
  and read their lessons. Such a request now runs with no `sys.user_id` (no
  lessons or files per user) and the agent logs a warning once. Upgrade
  note: upgrade `graphrt gateway` together with its agents, or first, to keep
  lessons per user working. A run started by a gateway older than this
  release cannot be rated as a user's own words through the new feedback
  route (`403`).
- `graphrt gateway` now sets `sys.user_id` of a run to the user whose token it
  verified, over anything the client sent, as `graphrt serve --verify-jwt`
  does. Before, a client could send its own `sys.user_id`, so a workflow that
  reads `{{#sys.user_id#}}` (one user's lessons with `learning.user`, one
  user's files) could run as another user behind a gateway, and saw no user
  when the client sent none.
- `graphrt plugin install <name>` and `graphrt plugin search` verify the
  minisign signature of the catalog index (`index.json.minisig`) against the
  graphrt-plugins catalog key before the index is parsed, as the desktop app
  does. Before, the CLI trusted any index it could download, so a fake index
  from a mirror, a misconfigured proxy or a replaced release asset could make
  it install any plugin. An index without a signature, with a signature of
  another key, or changed after it was signed is now refused, and tarballs are
  checked against the sha256 of the verified index. Nothing falls back to an
  unverified index. **Breaking** for custom catalogs: an index given with
  `--index` or `$GRAPHRT_PLUGIN_INDEX` needs a valid signature too. A mirror
  serves `index.json.minisig` next to the index, a catalog of another
  publisher names their key with the new `--index-key <KEY|PATH>` (or
  `$GRAPHRT_PLUGIN_INDEX_KEY`), and a local index under development needs the
  new `--allow-unsigned-index`, which is refused for `https://` indexes.
  Installs from a directory or a git URL are unchanged. See
  `docs/plugins.md`, "Catalog signatures".
- A validly signed catalog index that is older than the newest one already
  used from the same place and key is refused as a rollback (state in
  `~/.graphrt/plugin-catalog-state.json`).
- `graphrt-plugin` has a `catalog_signature` module (feature
  `catalog-signature`): the trusted catalog keys and the signature check, with
  no I/O, for hosts that fetch a catalog themselves.
- `graphrt serve` without an API key on an address other hosts can reach
  now answers `403` on `/v1/skills` and `/v1/learning`: anyone who reached
  the port could grant tools to skills and approve lessons, which outlives
  the run. On loopback and with an API key nothing changes.
- Skills of a bundle are recorded as `verified` only when the bundle is
  signed by a key the operator trusts (`--trust-key`,
  `$GRAPHRT_TRUSTED_KEYS`). A bundle signed with any key used to count.

## [0.6.2] - 2026-11-24

Binary HTTP bodies for WebAssembly plugins (`body_base64`, `"response_encoding":
"base64"`), which the supabase WebAssembly build needs for `upload_object`.
With it, graphrt-plugins ships WebAssembly builds of every supabase agent tool
and, on its new declarative `rest-kit` runtime, of open-meteo, currency-rates,
wikipedia and web-search. Measured there against the Node.js plugins (Linux
aarch64, 4-vCPU VM, mock upstream, min-size musl build): a cold `graphrt run`
of supabase `select_rows` takes 23.5 instead of 116.6 ms (p50) and serve plus
plugin hold 10.2 instead of 129.3 MiB after the runs; open-meteo,
currency-rates and web-search run cold in 16.3–18.1 instead of 102.9–106.3 ms
(p50, as workflow nodes) and hold 9.3–10.1 instead of 112.2–126.4 MiB. A warm
call is 1–3 ms slower than on Node.js (a fresh module instance per call). One
Rust API change for embedders: graphrt-wasm's `HttpRequest::body` and
`HttpResponse::body` are bytes (see **Changed**); plugins and the CLI are
unaffected. The gateway's cloud providers are still tested against API fakes;
real-cloud verification is pending.

### Added

- WebAssembly plugins can send and receive binary HTTP bodies: `graphrt::http`
  takes `body_base64` and, with `"response_encoding": "base64"`, answers with
  `body_base64` (guest SDK: `HttpRequest::body_base64`,
  `HttpRequest::response_encoding`, `HttpResponse::body_base64`). Text bodies
  work as before. Used by the supabase WebAssembly build's `upload_object`.

### Changed

- graphrt-wasm: `HttpRequest::body` is `Option<Vec<u8>>` and
  `HttpResponse::body` is `Vec<u8>`, so an embedder's `HttpEgress` passes bytes
  and no longer checks UTF-8 (the host does, for guests that ask for text).

## [0.6.1] - 2026-11-24

WebAssembly plugins as agent tools: a module can offer tools to the `agent`
node and make outbound HTTP requests through the same SSRF-safe egress as
`http-request` (additions to plugin ABI version 1). The supabase `user_rpc`
tool of graphrt-plugins (`wasm/supabase-rpc`) needs this release; against the
Node.js plugin it cuts a cold `graphrt run` from 118.8 to 18.4 ms p50 and the
agent's RSS from 127.0 to 9.2 MiB (Linux aarch64). `graphrt gateway` holds
1,000 concurrent SSE streams in ~45 MiB instead of ~76 MiB. Also: children no
longer inherit an AppImage's environment, and `--plugins` pointing at a
WebAssembly plugin's directory keeps its manifest permissions. The gateway's
cloud providers are still tested against API fakes; real-cloud verification is
pending. No breaking changes.

### Added

- WebAssembly plugins can offer agent tools and make outbound HTTP requests.
  A module lists `tools` in its manifest and exports `graphrt_tool_call`; the
  agent's per-call `tool_context` (e.g. an end user's JWT) reaches it only when
  the plugin has `permissions.secrets` and is trusted, and the host scrubs
  context values from tool results and errors. `graphrt::http` (plugins with
  `permissions.network`, builds with `http`) goes through the same SSRF-safe
  egress as `http-request`: public addresses unless `--allow-private-network`,
  no redirects, host-owned framing headers, at most 16 requests per call, a
  30 s timeout cap and body caps (new `WasmLimits` fields). `permissions.env`
  variables are handed to the guest as `env`. The Rust guest SDK gains
  `Manifest::tool`, `Plugin::call_tool`, `export_plugin!(P, tools)` and
  `http()`. From Rust: `WasmPlugin::load_with_host(.., WasmHost)`,
  `WasmPlugin::tools()`, the `HttpEgress` trait. Additions to ABI version 1;
  docs/wasm-plugins.md. Cost: +57.7 KiB (aarch64 musl `serve,llm,wasm,trust-gateway`).
  The pilot port, the supabase `user_rpc` tool in graphrt-plugins
  `wasm/supabase-rpc`, cuts a cold `graphrt run` from 118.8 to 18.4 ms p50 and
  the agent's RSS after runs from 127.0 to 9.2 MiB against the Node.js plugin
  (Linux aarch64).

### Changed

- `graphrt gateway` holds 1,000 concurrent SSE streams in ~45 MiB instead of
  ~76 MiB (Linux aarch64, peak RSS; plan §4.2 target 64 MiB, now the gate of
  `bench/budgets.toml`). Run streams from Unix-socket and `http://` agents go
  through a lean HTTP/1.1 client (`graphrt_gateway::stream_conn`, `httparse`
  only, already in the tree): one 2 KiB adaptive read buffer per stream instead
  of ~34 KiB of hyper and reqwest state (read, write and head buffers, the
  dispatch channel), agent frames parsed straight out of it, keep-alive reuse of
  finished streams' connections. The per-run supervisor future is 3.5 KiB
  instead of 7.9 KiB (no doubly stored `async fn` arguments). Warm TTFB
  overhead is unchanged or lower (Unix socket p50 0.247 vs 0.257 ms, loopback
  TCP p95 0.29 ms for both), gateway CPU per streamed chunk 8–10 % lower;
  binary +18 KiB (`gateway-core`, aarch64; +28 KiB on x86_64, 7.98 of 8 MiB).
  `https://` agents and the control calls keep using reqwest.

### Fixed

- `--plugins <dir>` pointing at a WebAssembly plugin's own directory no longer
  also loads its `.wasm` as a bare module (which lost the manifest's permissions).
- Programs graphrt starts no longer get an AppImage's environment. An
  application packaged as a Linux AppImage (e.g. the graphrt desktop app)
  runs with the bundle's folders in front of `LD_LIBRARY_PATH`, `PATH`,
  `PYTHONPATH`, … and `PYTHONHOME`, `GTK_PATH`, … pointing into it; plugin
  processes and stdio MCP servers (`inherit_env: true`, and the `PATH` /
  `HOME` … of the minimal environment), the `kill` of a plugin's process group
  and `git clone` of `install_from_git` inherited them, so the computer's own
  programs loaded the bundle's older libraries and failed (``libsystemd.so.0:
  version `LIBSYSTEMD_254' not found``). When the running binary is inside
  `$APPDIR`, every entry inside it is dropped for children; elsewhere nothing
  changes. New in `graphrt_core::child_env`: `apply_host_env`,
  `set_child_env`, `host_var`, `host_vars`, `host_env_fixes` and the
  `*_with` / `apply_env_fixes` variants taking explicit fixes.

## [0.6.0] - 2026-11-24

Faster plugin cold starts and deploys without a gateway: a warm process pool
for plugins in `graphrt serve` (`--plugin-pool`, `--plugin-idle`) with gateway
warm hints and a faster WebAssembly cold-start path, and `graphrt deploy
--target fly --direct` (preview), which puts one agent online on Fly.io with no
gateway. Also the Linux budgets of the gateway plan (`bench/targets.sh`) and the
fixes they found, and a fix for a crash on crafted redirects
(RUSTSEC-2026-0592). No breaking changes.

### Added

- `graphrt deploy --target fly --direct` (preview, in the default build:
  feature `deploy-fly`): puts one agent online at `https://<app>.fly.dev`
  with no gateway. Creates the Fly app and its public IPs, writes `--secret
  NAME` values and a generated API key as Fly secrets (the key is printed
  once), and runs the published graphrt image with the `.grt` bundle or
  workflow file delivered in the Machine's `config.files`, a `/readyz`
  readiness check and always-on or scale-to-zero (Fly proxy autostop) mode.
  A version becomes current only once healthy; older versions stay as
  stopped standby Machines without services. `graphrt deploy status |
  list-versions | rollback <v> | pause | resume | remove --direct` manage it.
  `--json` prints JSON Lines (`step` events, then one `result` or `error`)
  specified by `docs/schemas/deploy-direct.schema.json`; see
  [docs/deploy-direct.md](docs/deploy-direct.md). `status` reports
  `status` (online/paused/deploying/failed/offline), `current_version`,
  `last_deployed_at` and the Machines; `list-versions` reports
  `versions[{label, deployed_at, current, …}]`. A deploy that fails after
  storing a new API key prints it once in a `{"type":"api_key"}` line before
  the error, never in the error line. Tested against a fake Machines API,
  not yet on real Fly.
- `graphrt-provider-fly`: `direct` feature (`FlyDirect`), Machines API calls
  for machine update, metadata, IP assignments and app deletion, and the
  fake Machines API as the `fake` feature for tests of other crates.
- `graphrt serve --plugin-pool <n>` keeps `n` processes of each process plugin
  (up to 32) started from startup and replaces one that exits in the
  background, so no run on a running agent waits for a plugin to start (a
  Node.js host takes ~50 ms); requests spread over the processes, and a
  timeout restarts only the process that served it. `--plugin-idle <d>` stops
  an idle pool's processes (agent + Node.js plugin 73.5 MiB -> 5.9 MiB) until
  the next request or warm hint. Default `0`: unchanged (one process, started
  at its first node). From Rust: `PluginHost::with_pool(PoolConfig)`,
  `ProcessPool`, `PluginHost::warm_plugins()`. Measured on Linux aarch64: a
  run on a warm pool p95 3.9 ms, 300 ms after a warm hint p95 10.5 ms, vs.
  96 ms when the run has to start Node.js after an idle stop. Agent
  `serve,llm,plugins,trust-gateway` +27.1 KiB (aarch64 musl). The cold wake of
  a new agent is unchanged (Node.js's own start, ~51 ms, is its floor); see
  docs/plugins.md for that limit and docs/wasm-plugins.md for the WebAssembly
  path (cold wake p95 15 ms).
- Agent `POST /internal/v1/warm` (warm hint); the gateway sends it to the
  replicas a prewarm (`POST …/warm`, cron, predictive) finds already up
  (gateway core +3.1 KiB). `hello`'s `warm_plugins` now lists the plugins
  whose process is up instead of every loaded plugin.
- `graphrt serve --trust-gateway` starts process and HTTP plugins with the
  agent instead of at their first node (`PluginHost::prewarm`): a cold wake
  with a Node.js plugin no longer waits for the host after the dispatch.

### Fixed

- `release.yml` no longer tries to build the gateway archive for Windows: the
  gateway is Unix-only and does not compile there, so a tag build would have
  failed. Windows gets the agent archive only, as in the 0.5.0 release.
- `graphrt gateway`: warm first-byte overhead down from ~1.5 ms to ~0.25 ms
  (p50, Linux aarch64). Each client stream's first frame waited up to 1 ms
  for the heartbeat timer; a fresh run's stream read the store before its
  first frame; `start_run` made two store round trips it does not need
  (a duplicate read for a random id, a separate dispatch claim for an
  interactive run); SQLite statements were parsed again on every call.
- `graphrt gateway` started one blocking thread per store operation waiting
  for the SQLite connection (176 threads, 180 MiB RSS with 200 streams);
  operations now queue for it. With mimalloc built without transparent huge
  pages, a 32-frame broadcast per live run (a lagging stream catches up from
  the ring) and a smaller supervisor future, the gateway idles at 7 MiB
  instead of 20 MiB and holds 1,000 streams in ~76 MiB.
- `graphrt gateway`: a version's `min_replicas` prewarm that raced its first
  cold request was dropped as "in flight" and the pool stayed at one replica;
  background prewarms (`min_replicas`, cron, predictive) now wait for the
  in-flight wake and top up.

### Security

- Dependencies: `url` 2.5.8 -> 2.5.9 (RUSTSEC-2026-0592: stack overflow in
  `Url::origin()` on nested `blob:` URLs). The `http-request` node compares the
  origin of each redirect target, which a remote server chooses, so a crafted
  `Location` header could crash the process. Affects 0.5.0 and earlier.

## [0.5.0] - 2026-11-23

Scale to zero, everywhere. `graphrt gateway` (preview) is an always-on front of
scale-to-zero agents and the only writer of the run store: it holds every run's
stream, wakes agents on demand and re-dispatches runs after drains, lost
replicas and its own restarts, with on-prem active/passive HA, warm-up
(`POST /v1/deployments/{d}/warm`, predictive prewarm) and cost guards.
Providers for local processes, Kubernetes, Cloud Run, ECS Fargate, Lambda, Fly
and Azure Container Apps, and `graphrt deploy --target
local|k8s|cloud-run|ecs|lambda|fly|aca` ships immutable versions. The cloud
providers are tested against API fakes (conformance suite); real-cloud
verification is pending. Releases now ship a second build per platform,
`graphrt-gateway-<target>`, and a `:gateway` image; the agent build stays as
slim as before. The gateway core is 7.91 MiB (x86_64 musl, `min-size`), with
every provider 8.89 MiB. `graphrt serve --trust-gateway` is the agent side of the
gateway protocol, plus graceful drain, `/readyz` and Unix sockets. Contains
breaking changes (see **Changed**).

### Added

- Release assets: every platform gets a second archive,
  `graphrt-gateway-<target>` (features `gateway-all,eval,online-eval`: the same
  CLI plus `graphrt gateway` and `graphrt deploy` with every provider; it links
  mimalloc, the agent archive `graphrt-<target>` does not), with its checksum in
  `SHA256SUMS` and the same smoke test plus `gateway --help` / `deploy --help`.
  The container image gains `ghcr.io/bimapangestu28/graphrt:<version>-gateway`
  (also `<major.minor>-gateway` and `gateway`). `install.sh --gateway`
  installs the gateway build. `release.yml` builds both.
- `graphrt gateway` warm-up and cost guards (plan F4), all off or bounded by
  default ([docs](docs/gateway.md#warm-up-and-cost-guards)):
  `POST /v1/deployments/{d}/warm` prewarms the current version ahead of
  traffic; `warm.predictive` learns per-deployment arrival patterns (288
  five-minute slots, weekdays and weekends apart, 2.3 KiB) and prewarms
  `lead_secs` before expected traffic (hit rate 81–84 % in the seeded
  simulation, target ≥ 70 %); `warm.max_warm_replica_secs_per_day` caps the
  idle replica-seconds kept warm per UTC day (prewarms refused, idle replicas
  released at once; runs still wake on demand); `wake_storm.max_parallel_wakes`
  (default 16) bounds provider wakes in flight gateway-wide and
  `prewarm_jitter_ms` (default 1000) spreads prewarms. Cron prewarms are
  jittered and no longer delay the fire. New metrics:
  `graphrt_gateway_prewarm_{started,hits,misses}_total{source}`,
  `…_warm_replica_seconds`, `…_warm_budget_replica_seconds`,
  `…_wakes_in_flight`, `…_wakes_gated_total`. Binary (`min-size`,
  `--features gateway`): +60.8 KiB x86_64 musl (9,441,208 -> 9,503,416 B),
  +48.2 KiB aarch64 musl (8,074,536 -> 8,123,944 B), +48.6 KiB macOS arm64
  (7,011,360 -> 7,061,136 B).
- `graphrt gateway` preempts runs shortly before a platform's request cap
  (Cloud Run 60 min, Container Apps standard ingress 240 s) and re-dispatches
  them, so long runs continue across the cap: the gateway sends
  `preempt_after_ms` and `serve --trust-gateway` preempts the execution itself.
  Versions past the 7-day pool are retired on the platform too (Cloud Run
  traffic tags, Container Apps revisions, Fly Machine pools), with retry.
- The `kubeconfig` feature of `graphrt-provider-k8s` reads kubeconfig files
  without per-struct deserializers, so `gw-k8s-kubeconfig` is smaller.
- `graphrt gateway` runs deployments on Kubernetes, Cloud Run, ECS Fargate,
  Lambda, Fly and Azure Container Apps, besides local processes: cargo
  features `gateway-k8s` (`gateway-k8s-in-cluster` without kubeconfig),
  `gateway-cloud-run`, `gateway-ecs`, `gateway-lambda`, `gateway-fly`,
  `gateway-aca` and `gateway-all` of `graphrt-cli` (`gw-*` / `deploy-*` of
  `graphrt-gateway`).
  Providers are named under `providers:` in `gateway.yaml` and picked per
  deployment (`provider:`); endpoints and credentials come only from that
  operator configuration. Cloud Run requests carry the invoker ID token
  (`X-Serverless-Authorization`); Lambda runs go through
  `InvokeWithResponseStream`. `graphrt deploy --target
  k8s|cloud-run|ecs|lambda|fly|aca` applies a version with the provider's deploy
  driver and registers it with the gateway. See
  [docs/gateway.md](docs/gateway.md#providers).
- `Idempotency-Key` for side effects, since execution is at-least-once per
  node (retries, and the re-run of an in-flight node when a preempted run
  resumes). `http-request` sends `Idempotency-Key: <run_id>:<exec_id>` on
  POST, PUT, PATCH and DELETE: the same for every attempt and re-execution of
  a node execution, different for any other; a workflow-set header wins and
  `idempotency_key: false` turns it off. Plugins receive the key as
  `idempotency_key` in `node.run` (process and WebAssembly), exposed by the
  Rust, Python, TypeScript and WebAssembly guest SDKs.
  `NodeContext::idempotency_key()` in `graphrt-core` builds it. See
  [docs/workflow-format.md](docs/workflow-format.md#http-request).
- `graphrt serve --deployment NAME` (or `$GRAPHRT_DEPLOYMENT`), now a flag of
  `serve` itself (it was part of `--trust-gateway`): webhook idempotency run
  ids include the deployment, derived exactly as `graphrt gateway` derives them
  (`hook-` + first 32 hex digits of `sha256("hook|<deployment>|<hook>|<key>")`),
  so servers of different deployments can share a store and a delivery maps to
  one run whichever of the two receives it. Without it, ids are derived as
  before. See [docs/serving.md](docs/serving.md#idempotency).
- `graphrt-provider-fly` (feature `provider-fly`): the Fly
  Machines provider of the upcoming `graphrt gateway`. A deployment version is
  a pool of pre-created Machines, woken with `start` (suspended snapshots
  first), released with `suspend` falling back to `stop`, addressed over 6PN.
  Its `deploy` driver (`graphrt deploy --target fly`) creates the app, writes
  Fly app secrets from `env:`/`fly:` references and creates the stopped pool
  with `kill_timeout` = `grace_secs` (≤ 300 s). Hand-rolled Machines REST
  client, no Fly SDK; passes the provider conformance suite against a fake
  Machines API. Not wired into a binary yet. See
  [docs/gateway-fly.md](docs/gateway-fly.md).
- `graphrt-provider-api` crate: the `Provider` / `DeployDriver`
  traits, capabilities and error kinds of the upcoming `graphrt gateway`, the
  shared provider HTTP layer (token bucket per provider API, jittered retry,
  token cache with one refresh on 401) and the C1–C13 provider conformance
  harness with a scripted fake HTTP server; `Provider::invoke` lets a
  platform without an HTTP address (Lambda) carry the gateway's requests, and
  `max_grace_secs = 0` marks a platform where no preemption is possible;
  `ProviderErrorKind` is `#[non_exhaustive]` and has a `PlatformTimeout` kind
  for a run cut at such a platform's time cap (Lambda), recorded as
  `failed{platform_timeout}` and never retried. No user-visible change yet.
- `graphrt-gcp` crate (gateway plan F2, GCP family), each part behind its own
  cargo feature and without a Google SDK. `auth-gcp`: access and ID tokens from
  the metadata server or a service-account key (RS256 JWT signed with `ring`,
  exchanged at the OAuth 2.0 token endpoint), cached until `exp - 5 min`, one
  shared fetch per token, one refresh after a 401, ±5 min clock skew corrected
  from the token endpoint's `Date`, never logged. `provider-cloud-run`: the
  Cloud Run provider (`Addressing::Url`, platform-scaled, min instances 0,
  startup CPU boost, request-based billing, 10 s grace -> preempt, 60-min cap  -> 
  planned preempt); `deploy-cloud-run`: its deploy driver over the Cloud Run
  Admin API v2 (one traffic tag per version so old versions stay wakeable
  until retired) and Secret Manager references. Conformance C1–C12 against fake Google APIs; see
  [docs/gateway-cloud-run.md](docs/gateway-cloud-run.md) for IAM roles and what
  still needs a real project.
- `graphrt-provider-k8s` crate: the Kubernetes provider of the
  upcoming gateway, for self-hosted clusters, kind/k3s, GKE, EKS and AKS.
  Scales a version's Deployment 0↔N through the `scale` subresource
  (compare-and-swap, singleflight per version), picks the released replica
  as the scale-in victim with `pod-deletion-cost`, tracks readiness from
  EndpointSlice watches, and server-side applies Deployment + Service with
  Secret references only. Cluster auth: in-cluster service account, kubeconfig
  token / token file / client certificate / exec plugins, and a `TokenSource`
  hook for EKS, GKE and AKS tokens. Minimal REST on the shared provider HTTP
  layer, no `kube` / `k8s-openapi`. Passes the shared C1–C13 harness against an
  emulated API server and an opt-in kind test. See
  [docs/kubernetes-provider.md](docs/kubernetes-provider.md).
- `GET /v1/runs/{id}/events` honours `Last-Event-ID` (`N` resumes after event
  `N`, `N.k` at event `N`), so reconnecting clients get the rest of the run
  without gaps or duplicates.
- `graphrt serve --trust-gateway --deployment NAME`: the agent side of the
  gateway protocol (`Graphrt-Protocol: 1`). Signed (`Graphrt-Sig`,
  HMAC-SHA256 over method, path, deployment, run id, epoch, a per-request
  nonce and the body hash,
  key ids from `$GRAPHRT_GATEWAY_KEYS` for rotation, ±30 s window, replays
  refused) `/internal/v1` routes: `hello`, `runs` (start, or resume with the
  snapshot in the body; same epoch attaches, never re-executes),
  `runs/{id}/stream` (reattach to a running execution from any
  `Last-Event-ID`, response text included), `runs/{id}/abort`, `drain`, and `orphans`. A gateway-started run
  whose stream breaks is preempted after 3 s without a reattach and held for
  `--reclaim-grace-secs` (60) as an orphan that the gateway pulls
  (`GET /internal/v1/orphans`), instead of being aborted. Cargo
  feature `trust-gateway` (default; no new dependency). See [docs/gateway-protocol.md](docs/gateway-protocol.md).
- `graphrt serve --listen unix:/path` (alias of `--addr`): listen on a Unix
  socket created mode `0600`.
- `CoordinationStore` in `graphrt-core` (versioned objects written with
  `create_if_absent` / `compare_and_swap`), implemented by the memory and
  directory stores, and the abstract store conformance suite
  `graphrt_core::store_conformance` (feature `store-conformance`), including
  a property test of retried, overlapping and lost-reply appends.
- Graceful shutdown for `graphrt serve`: SIGTERM and SIGINT start a drain that
  refuses new runs (`503` + `Retry-After`, `GET /readyz` turns `503
  draining`), pauses every active run (async, streaming and blocking),
  preempts the ones still busy shortly before `--drain-timeout` (default
  `4s`), stores them and exits `0`. Drained runs end `paused` with reason kind
  `drained`, never `failed`; async and webhook runs are resumed by the next
  server on the same store (`--no-resume-drained` to opt out). Before, a
  SIGTERM was ignored when graphrt ran as PID 1 of a container (the image has
  no init) and every active run was lost to the SIGKILL. See
  [docs/serving.md](docs/serving.md#shutdown-and-restarts) and the grace
  periods per platform in [docs/deploy.md](docs/deploy.md#graceful-shutdown).
- `RunHandle::preempt` / `preempt_with` and `RunHandle::pause_with` in
  `graphrt-core`: a preempt cancels in-flight nodes and pauses at once; a
  cancelled node is saved as pending with its `exec_id` and runs again on
  resume (at-least-once per node), and container bodies resume at the item
  that was running.
- `GET /readyz` readiness endpoint.
- `graphrt-provider-aws` crate: AWS targets of the upcoming
  gateway without the AWS SDK. `auth-aws` is a hand-rolled SigV4 signer
  (header and presigned), the credential chain env -> container endpoint (ECS
  task role, EKS Pod Identity) -> STS web identity (IRSA) -> IMDSv2 with caching,
  refresh-once on 401/403 and clock-skew correction, and presigned EKS tokens.
  `provider-ecs` runs one ECS Fargate task per replica (`RunTask` / `StopTask`
  / `DescribeTasks` / `ListTasks`, `stopTimeout` ≤ 120 s, for async and cron
  runs). `provider-lambda` runs short synchronous runs (≤ 14 min) through
  `InvokeWithResponseStream` and Lambda Web Adapter, detects buffered replies
  and ends over-long runs with an explicit `platform_timeout`. App Runner is
  not supported (closed to new customers). The `deploy-ecs` / `deploy-lambda`
  features add the `DeployDriver`s of `graphrt deploy`: an ECS task definition
  revision per version (secrets as Secrets Manager / SSM `valueFrom`
  references, `stopTimeout` ≤ 120 s), and a Lambda container-image function
  created or updated, published, aliased by version, with Lambda Web Adapter
  streaming settings and an IAM Function URL in `RESPONSE_STREAM` mode. See
  [docs/gateway-aws.md](docs/gateway-aws.md). No user-visible change yet.
- `graphrt gateway` (preview, opt-in `--features gateway`, crate
  `graphrt-gateway`): an always-on front of scale-to-zero agents and the only
  writer of the run store. SQLite (WAL) store with in-process `VACUUM INTO`
  backups and import of `graphrt serve --store` directories; per-deployment
  API keys and JWT `iss`/`aud` with a JWKS cache; per-IP and per-user GCRA
  limits; activator (hold + singleflight wake + bounded, age-limited queue),
  least-loaded scaler 0 -> N, idle release and reconciliation; quotas
  (`max_replicas`, `max_queued`, `max_wakes_per_hour`); webhooks whose run
  record is the idempotency marker, with a completion-callback outbox; cron
  with time zones, an explicit DST policy, catch-up, deterministic jitter and
  prewarm; immutable versions with a 7-day pool for paused runs; re-dispatch
  of drained, preempted and orphaned runs, and reclaim after a gateway
  restart; `/metrics`; `graphrt gateway --dev`, `key`, `import`, `check`;
  local-process provider; `graphrt deploy --target local`. The gateway build
  uses mimalloc, agents do not. See [docs/gateway.md](docs/gateway.md).
- Gateway active/passive for on-prem (`ha:` section, store tier T1-AP): two
  `graphrt gateway` processes share the SQLite store and a lease on one volume
  (one host, or DRBD / a SAN LUN). A passive opens nothing and does not listen;
  it takes over when the active exits (`flock` released), releases on SIGTERM,
  or (`takeover: auto`) stops heartbeating for `stale_after_ms`, killing a
  frozen holder on the same host. Every take raises a fencing token that each
  store write checks inside its SQLite transaction, so a superseded active can
  never commit again (I8); a self-fence stops an unconfirmed active even
  earlier. Takeover verifies the store (`quick_check`) and restores the newest
  backup when it is missing or corrupt, then reclaims runs as after a restart;
  cron and webhook run ids keep fires and deliveries single across failovers.
  `graphrt gateway --ha-node`, `graphrt gateway ha status|promote`. Docs with
  systemd units and unsupported volumes (NFS, SMB, RWX) in
  [docs/gateway-ha.md](docs/gateway-ha.md).
- `graphrt-provider-api` crate: the `Provider` / `DeployDriver`
  traits, capabilities and error kinds of the upcoming `graphrt gateway`, the
  shared provider HTTP layer (token bucket per provider API, jittered retry,
  token cache with one refresh on 401) and the C1–C13 provider conformance
  harness with a scripted fake HTTP server; `Provider::invoke` lets a
  platform without an HTTP address (Lambda) carry the gateway's requests, and
  `max_grace_secs = 0` marks a platform where no preemption is possible.
  No user-visible change yet.
- `graphrt-provider-azure` crate: the Azure provider family of the
  upcoming gateway, without an Azure SDK. `auth-azure`: Entra ID tokens from
  managed identity (`IDENTITY_ENDPOINT`, IMDS), client secret, PS256
  certificate assertion and workload identity federation, cached until
  `exp - 5 min`. `provider-aca`: Azure Container Apps provider
  (scale-to-zero HTTP rule, one label URL per deployment version, single-flight
  warm-up). `deploy-aca`: deploy driver over ARM REST with revision labels,
  7-day retention of old versions and Key Vault secret references. Passes the
  shared conformance harness against fake servers; +48.8 KiB (`auth-azure`)
  and +48.8 KiB (`provider-aca`) on macOS arm64. See
  [docs/deploy-azure.md](docs/deploy-azure.md), including what still needs a
  real subscription and the RBAC roles.
- `docs/gateway.md` has a "Measured so far" table: agent exec -> `/healthz`,
  gateway restart, gateway start, a first run that wakes a local agent from
  zero (p50 17.4 ms with `curl`), HA takeover, Kubernetes (kind) wake p95
  812 ms and the gateway binary sizes (core 6.69 MiB, `gateway-all`
  7.40 MiB, macOS arm64). It states that Cloud Run, Container Apps, ECS,
  Lambda and Fly are tested against API fakes only. The quick start installs
  from git until the gateway is released. The kind
  measurement is in `docs/kubernetes-provider.md`, the README row names
  `graphrt deploy --target`, and the docs index groups the gateway guides.

### Changed

- Release binaries are published only after the test suite passed on Linux,
  macOS and Windows, each binary is smoke tested on its own OS (x86_64 macOS
  is cross built only), and the Windows `.exe` links the C runtime statically
  (no `VCRUNTIME140.dll`).
- **Breaking:** `gateway.yaml` values are typed as YAML resolves them: a string setting given
  an unquoted number (`name: 2024`) is refused with its path and line
  (`deployments[0].name (line 3, column 11): invalid type: integer `2024`,
  expected a string`); quote it. Errors in the file now name the setting's path
  and line.
- **Breaking:** `graphrt serve`: a bad query parameter is answered
  `400 Failed to deserialize query string: <field>: <reason>`; request bodies
  keep axum's statuses and texts (415, 400, 422 with the field path).
- **Breaking:** `graphrt serve --verify-jwt` refuses to start without an API key on every
  address, loopback included. A reverse proxy on the same host forwards the
  internet to a loopback port (and one that rewrites `Host` also passes the
  DNS-rebinding check), which made run lists, events and resume of every user
  public. **Migration:** set `GRAPHRT_API_KEY` (or `--api-key-env VAR`) next to
  `--verify-jwt`; user tokens keep working without it on the client side.
- **Breaking:** `graphrt serve --verify-jwt`: a run started with a user token streams only
  `response` (answer) events, `run_started` and the terminal event, and its
  blocking result only `run_id`, `status`, `outputs`, `answer`, `usage`,
  `reasons`, `error_type`, `reason` and `elapsed_ms`. Node events (inputs,
  outputs, tool results, retrieved documents, rendered prompts when capture
  is on), `run_failed`'s error text and the pause snapshot are no longer sent
  to end users. API-key callers are unchanged; resume and run reads still take
  only the API key. **Migration:** clients that read `node_chunk` should read
  `response` events instead; to keep the old behaviour for trusted clients,
  pass `--user-events all`.
- **Breaking:** OpenTelemetry presets (`--otel-preset`, `GRAPHRT_OTEL_PRESET`) refuse to
  start when the preset's credential header (`Authorization`, `x-api-key`)
  would go to a host other than the preset's, because an explicit
  `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` or a pushed
  `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT` points elsewhere, or over plain
  `http://` to a non-loopback host. `--langfuse-scores` refuses plain `http://`
  to a non-loopback host too. **Migration:** point the preset at its backend
  with its base URL variable (`LANGFUSE_BASE_URL`, `PHOENIX_COLLECTOR_ENDPOINT`,
  ...), use `https://` for a self-hosted backend on another machine, or set
  the credentials yourself in `OTEL_EXPORTER_OTLP_HEADERS` when exporting
  through a collector.
- **Breaking:** `POST /v1/runs/{id}/feedback` with a user token (`--verify-jwt`) accepts
  only runs started with a token of the same user. Run records gain
  `user_verified` (`true` when `user_id` is a verified `sub`, kept on resume,
  `false` for records written before this release). A run started with the
  API key and a body `user_id` is no longer rateable by that user's token: the
  body value is an unverified label, so a key holder could make any run
  rateable by anyone. **Migration:** let end users start the runs they rate
  with their own token; API-key callers can still post feedback for any run,
  with `user` in the body.
- `graphrt-gateway`, `graphrt-provider-api`, `graphrt-provider-k8s`,
  `graphrt-provider-aws`, `graphrt-provider-azure`, `graphrt-provider-fly` and
  `graphrt-gcp` are published on crates.io (they were internal), so
  `cargo install graphrt-cli --features gateway-all` works from crates.io.
  Their Rust APIs are young and may change between minor releases.
- Smaller binaries from less generic code, no feature removed. YAML is parsed
  by one function (`graphrt_core::yaml::to_value`) and every document then
  deserialized from a `serde_json::Value`; node configs and HTTP request bodies
  no longer go through `serde_path_to_error` (the offending path is recovered
  from the error, only when there is one: `graphrt_core::value_path`); the
  stores' blocking jobs and the background tasks share one tokio task type
  (`graphrt_core::task`); sorts with unique keys are unstable sorts. Gateway
  core (`min-size`): x86_64 musl 9,042,760 -> 8,291,784 B (8.62 -> 7.91 MiB,
  −733 KiB, now within the plan's 8 MiB), aarch64 musl 7,668,672  -> 
  7,112,896 B (−543 KiB), macOS arm64 6,758,768 -> 6,259,824 B (−487 KiB);
  `gateway-all` x86_64 10,077,000 -> 9,324,616 B (8.89 MiB, within 9 MiB),
  aarch64 −545 KiB, macOS −471 KiB. `bench/budgets.toml` holds x86_64 to
  8 / 9 MiB.
- Smaller binaries wherever SQLite or C code is linked: builds from this
  repository (CI, release binaries, the container image) compile the bundled
  SQLite without full-text search, R*Tree, STAT4, dbstat, soundex, column
  metadata and extension loading, which graphrt never used, plus SQLite's
  recommended `OMIT_DEPRECATED` / `OMIT_SHARED_CACHE`, and the C dependencies
  of the static musl builds without unwind tables (`.cargo/config.toml`).
  `base64` and `sha2` are no longer linked in two versions. Gateway core
  (`min-size`): x86_64 musl 9,503,416 -> 9,040,840 B (−451.7 KiB), aarch64
  musl 8,124,200 -> 7,667,392 B (−446.1 KiB), macOS arm64 7,061,136  -> 
  6,758,752 B (−295.3 KiB); `gateway-all` −461.1 / −449.2 / −311.5 KiB.
  `bench/budgets.toml` now gates `gateway-core` and `gateway-all` per
  architecture. `cargo install graphrt-cli` from crates.io still builds SQLite
  with libsqlite3-sys's defaults.
- The `trust-gateway` feature is about 40 % smaller (slim agent, `min-size`:
  +73 KiB instead of +126 KiB on Linux musl aarch64, +89 instead of +150 KiB
  on x86_64), with a budget in the CI gate (`agent-slim-gateway`, measured +
  about 5 %; `budget-gate.py` gained `delta_of` / `delta_kib`). Agents no
  longer report orphans (`--gateway-url` is gone): the gateway pulls them with
  `GET /internal/v1/orphans` after a lost stream as after a restart, so an agent
  never calls the gateway. One handler routes `/internal/v1` and boxes each endpoint's
  future, background tasks share one boxed task type, the gateway stream uses
  the public stream's type (its `hello` comes from the guard), request bodies
  are read from a JSON tree with the snapshot decoder of the run store, and
  responses are written as text. Behavior changes on the agent side of the
  (unreleased) gateway protocol: a start or reattach for an execution that
  already finished is `409 finished` instead of a replay of its stored events
  (its outcome reached the gateway on a stream or is held as an orphan), and
  the agent no longer rewrites an unreclaimed run as `failed{owner_lost}` in
  its own store (the gateway owns that decision). Refusals carry short, static
  messages.
- **Breaking (`graphrt-core` store API, 0.5.0).** `RunRecord` is
  `#[non_exhaustive]` (build it with `RunRecord::running` or the new
  `RunRecord::queued`) and gains `deployment`, `deployment_version`, `epoch`
  and `owner`; `RunStatus` gains `Queued`. `RunStore::append_events` takes the
  index of the batch's first event (`append_events(run_id, first_index,
  &events) -> event_count`) and is idempotent per index range: a retried batch
  is stored once, a gap or an altered retry is a `Conflict`. New
  `RunStore::put_if` (a write fenced by the record's epoch, `StoreError::
  Precondition` otherwise) and `RunStore::claim_dispatch` (queued/paused  -> 
  running at `epoch + 1`); `claim_resume` increments the epoch too.
  `event_count` is now the index of the next event and keeps counting past
  the store's per-run cap. `graphrt serve` writes final states with `put_if`,
  and an event batch whose write failed goes out again at the same index with
  the next one instead of being lost. See
  [docs/gateway-protocol.md](docs/gateway-protocol.md#run-store-contract).
- Every SSE event of `graphrt serve` has an `id:`: the event's index in the
  run's log (continuing across resumes), `<index>.<k>` for `response` text;
  `lagged` events have none.
- `graphrt serve` writes a run's events to the store every 32 events **or**
  250 ms after the first unwritten one (before: only every 32 events), so
  replays trail live runs by at most a quarter second. Store writes failing
  with an I/O error are retried five times with backoff (about 0.8 s); a
  paused run whose snapshot cannot be stored gets `error_type:
  store_unavailable` instead of only a log line.
- A streaming caller or `/events` listener that falls behind a fast run is
  refilled from the run's in-memory feed instead of silently skipping events
  (streaming starts skipped them before); only events beyond the feed's first
  10,000 are reported with a `lagged` event.
- The example Fly config sets `kill_signal` and `kill_timeout`.
- The `eval` and `online-eval` cargo features of `graphrt-cli` are no longer
  on by default (`online-eval` needs `eval`), so `cargo install graphrt-cli`
  and `docker build .` are smaller. Enable them with
  `--features eval,online-eval` (Docker: `--build-arg
  EXTRA_FEATURES=eval,online-eval`). The release binaries, Homebrew formula
  and GHCR image are built with both, as in 0.4.0. `jwt`, `scores` and
  `langfuse` stay on by default.

### Fixed

- Gateway HA: a passive now takes over from an active frozen (`SIGSTOP`, VM
  pause, CPU starvation) *inside* a heartbeat. The heartbeat holds
  `graphrt-gateway.lease.lock` for its write + fsync + rename (4 ms p50, 8 ms
  max on macOS APFS, about 2 % of a 200 ms beat, longer under load), and a
  process frozen there kept the lock, so every passive poll found it busy and
  waited until the process resumed: no steal, no kill (the cause of a
  `gateway_failover` "no steal" failure under CPU load). A lock still busy
  after `stale_after_ms` now means its holder is frozen, and the passive
  applies the usual rules without it (the lease file is replaced atomically;
  the store fence still orders the tokens): it kills the frozen holder on
  the same host and takes over after `stale_after_ms` (1.56–1.89 s with
  1500 ms, real processes, 13 runs at load average 59–126). `ha promote` goes through such a lock as
  well. The failover simulation now freezes processes inside the lock (with
  the heartbeat's write landing late on resume) and checks that a frozen
  active on one host loses the lease before it resumes: 147 violations in
  1,000 seeds without the fix, 0 in 10,000 with it. `gateway_failover`
  freezes its active with the lease lock held, so the case runs every time.
- `graphrt gateway`: a `socket_dir` too long for Unix socket paths (104 bytes
  on macOS, 108 on Linux, e.g. a deep `$TMPDIR`) made every local agent exit
  with status 2 (`agent exited during start-up`). The gateway now puts the
  agents' sockets and pid files in a short private directory,
  `/tmp/graphrt-gw-<hash of socket_dir>` (0700, owner checked, the same after
  a restart so orphans are adopted), and logs it. Tests with a long base
  directory in `graphrt-gateway/tests/local_provider.rs` and
  `graphrt-cli/tests/gateway_dev.rs`.
- The `gateway` feature includes `trust-gateway`. A
  `--no-default-features --features gateway` build answered every run of
  `graphrt gateway --dev` (and of `kind: local` deployments) with
  `agent exited during start-up (exit status: 2)`: its local agents are
  `graphrt serve --trust-gateway` of the same binary, which that build could
  not run. Costs 48.8 KiB on the gateway core build (macOS arm64, `min-size`:
  6,961,376 -> 7,011,360 B) and 81.1 KiB on `gateway-all`. New test
  `crates/graphrt-cli/tests/gateway_dev.rs`, run by the new CI job
  `gateway without default features` (and `scripts/ci-local.sh` job
  `minimal-gateway`).
- `graphrt gateway`: a prewarm (cron `prewarm_secs`, `min_replicas` of a new
  version) went around the pool's singleflight and the wake quota, so a prewarm
  and a cold request at the same moment could start two replicas, and prewarms
  did not count against `max_wakes_per_hour`. Prewarms now join the in-flight
  wake and are counted.
- `graphrt gateway` no longer loses a run without a checkpoint when the gateway
  restarts. Each accepted run request is written to the store in the
  transaction that creates the run (no extra write), without the start inputs
  the version declares `type: secret` and without the inputs mapped from
  request headers (`user_jwt`); only their names are kept (`needs_secrets`).
  After a restart such a run is re-dispatched from the stored request with the
  same run id; only one that needs a secret ends `failed{owner_lost}` with
  `credentials_required: it needs the secret inputs …`, so the client submits
  it again. `graphrt deploy` and `graphrt gateway --dev` register the
  workflow's secret inputs with the version (`secret_inputs` on
  `POST /admin/v1/deployments/{name}/versions`); a version registered without
  them has every input treated as secret, so nothing undeclared is persisted.
  In the gateway crash simulation (40 seeds on a one-URL platform) the 18 runs
  that used to end `owner_lost` now finish; the 14 that carry a secret end
  `credentials_required`.
- `graphrt gateway` no longer loses a run whose executor disappears without an
  outcome. On a one-URL platform (Cloud Run, ACA, Lambda), where no orphan can
  be pulled from an instance, or when no orphan comes within the reclaim grace
  (the instance is gone), the run is re-dispatched at the next epoch from its
  latest stored snapshot, else from its request with the same run id (nodes may
  run again: at-least-once, keyed by `Idempotency-Key`). It ends
  `failed{owner_lost}` only when that is impossible, and says why: the
  request's credentials expired, the executor was lost 4 times in a row
  (`SupervisorSettings::max_lost_executions`), or it needs a secret input after
  a gateway restart (see below). A re-dispatch that reaches
  the instance still holding the lost execution retries its `409
  epoch_conflict` until that instance preempted it. New metric
  `graphrt_gateway_lost_executions_total`.
- `graphrt serve` drain: runs could be left `running` at the drain deadline (and
  marked failed by the next start) when the store was slow. The preemption
  reserve assumed 10 ms per active run, but a `--store` directory serialises
  writes behind one lock and syncs several files per write, so on a busy disk
  the final writes of many runs stopped at once overran it (seen as 8 of 10
  runs paused under load). The reserve now uses the store's measured recent
  write latency (three writes per run, at least 10 ms) and is recomputed while
  the drain waits.
- Telemetry: `DO_NOT_TRACK=` (empty) and values such as `yes`/`no` now turn
  telemetry off, as documented ("anything but `0`/`false`"); only `0` and
  `false` leave it alone. A build with a telemetry endpoint that the user did
  not opt into no longer creates the config directory and `telemetry.lock` on
  every `run` / `serve`; only the `telemetry` command, or telemetry being on,
  writes there.
- `--langfuse-scores` posted to `.../api/public/otel/v1/traces/api/public/scores`
  when `LANGFUSE_BASE_URL` already named the OTLP traces endpoint (which the
  preset accepts). Preset base URLs now drop the traces path.
- `graphrt serve`: resuming a paused run whose workflow is no longer served
  answered `404` but left the run `running` until the next restart, so it
  could not be resumed or deleted. It stays `paused` now.
- Windows: plugin manifests no longer accept rooted paths such as `/etc/x` or
  `\x` for `module`, checksums or the entrypoint (they are not "absolute" on
  Windows, yet escaped the plugin directory when joined).
- Windows: `file:///C:/dir/index.json` URLs work for `GRAPHRT_PLUGIN_INDEX` and
  catalog tarballs.
- Windows: a killed or wedged process plugin takes its child processes with it
  (`taskkill /T`), and plugin and MCP stdio processes get `TEMP`, `TMP` and
  `PATHEXT` besides `SYSTEMROOT`, `USERPROFILE` and `APPDATA`.
- Windows: the Python code node keeps the host `PATH` and `SYSTEMROOT`, without
  which CPython cannot start (the Unix default `PATH` does not exist there).

### Security

- Plugin manifests: a process plugin's `cwd` must be a relative path inside
  the plugin directory, and a relative `command` must not contain `..`, so a
  manifest cannot point the process at files outside its directory. Bare
  names on `PATH` (`python3`) and absolute system paths stay allowed.
  **Migration:** move a `cwd` such as `../shared` inside the plugin, or start
  the process through a script in the plugin directory, as the
  `rust-text-stats` example now does (`run.sh`).
- Bundles: extraction refuses Windows device names (`CON`, `PRN`, `AUX`,
  `NUL`, `COM1`-`COM9`, `LPT1`-`LPT9`, with any extension) in any path
  component, and paths that differ only in case, which overwrite each other
  on case-insensitive file systems so a verified file could be swapped.
- URLs are shown without `user:password@` userinfo in startup lines, errors
  and `Debug` output: `OtelConfig`, the preset's resolved settings, the
  Langfuse uploader, JWKS, webhook callback and telemetry endpoints.
- Run data written to disk is owner-only on Unix (`0600` files, `0700`
  directories): the `serve --store` directory (records, events, snapshots,
  `scores.json`, `.lock`), replay cassettes, and `graphrt eval -o` / `--junit`
  reports. They hold prompts, answers and user data and were created with the
  umask, so usually world-readable. Existing files keep their mode; run
  `chmod -R go= <store-dir>` once to tighten an existing store. The four
  "fresh owner-only temp directory" implementations (bundle configs, the
  Python runner, catalog and git plugin installs) now share
  `graphrt_core::private_fs`. (Low; 0.4.0 is affected.)
- `graphrt serve`: human feedback could fill a run's 256-score cap and make
  every later online-evaluator score of that run fail to store, so an end user
  (`--verify-jwt`) could keep a safety judge from ever scoring their own runs.
  The cap now counts each source (`human`, `online`) separately. (Low; 0.4.0
  is affected.)
- `graphrt serve`: `POST /v1/runs/{id}/feedback` parsed the JSON body (and
  answered `415`/`400`) before checking the API key or user token, so
  unauthenticated callers could make the server parse up to
  `--max-body-bytes` of JSON per request. It now authenticates first, like
  every other route. (Low; 0.4.0 is affected.)
- With OpenTelemetry content capture on, the agent's `tool_result` progress
  (and so `gen_ai.tool.call.result`, `-o events` output and stored run events)
  carried the tool's raw result text, so a tool echoing its `tool_context`
  (for example an upstream error repeating the end user's JWT) leaked the
  plaintext. It now carries the same masked text the model sees, masked before
  it is cut to `max_tool_output_chars` so no prefix of the secret survives.
  Affects 0.4.0 with capture on.
- `graphrt plugin install <name>`: errors that quote a catalog tarball's
  contents (a refused entry path, a manifest field) no longer print its
  control characters, so a published plugin cannot send terminal escape
  sequences (OSC 52 clipboard writes, screen clears). Catalog text also has
  Unicode bidirectional formatting characters (U+202E and friends) replaced,
  and plugin manifests refuse control characters in node kinds and tool
  names, which `plugin install`, `list` and `info` print. Affects 0.4.0.
- `graphrt plugin install <name>` extracts into, and `plugin install
  <git-url>` clones into, an owner-only (`0700`) scratch directory. Both used
  the umask, so under a permissive one (`000`) in a
  shared `/tmp` another local user could replace a file between the checksum
  check and the copy into the plugin directory. Affects 0.4.0.
- `install.sh` refuses a `--version` / `GRAPHRT_VERSION` with characters other
  than those of a release tag: a `/` could point the archive and its
  `SHA256SUMS` at another repository's release
  (`v1/../../../../other/repo/releases/download/v1`). `GRAPHRT_DOWNLOAD_BASE`
  must be `https://` or `file://`; with wget, an `http://` mirror was fetched
  without TLS. Affects the 0.4.0 installer.
- `packaging/homebrew/render-formula.sh` accepts only a semver version and
  64-hex digests, which it pastes into Ruby that `brew` evaluates, and no
  longer prints a formula with an empty `sha256` when an archive is missing
  from `SHA256SUMS`.
- Release workflow: a manual run's `tag` input must name an existing `v*`
  tag, and every job checks out `refs/tags/<tag>`, so a branch with the same
  name can no longer be built and published as that release (the input was
  used unchecked as the ref and the release tag). `cargo-zigbuild`, which runs
  in the jobs that produce the release binaries, is pinned to 0.24.1, and no
  release job keeps checkout credentials.
- Dependencies: `wasmi` 2.0.1 (yanked) is updated to 2.0.2. The remaining
  `cargo deny` ignores (unmaintained, no vulnerability) carry a reason and a
  review date.
- A workflow could grow a variable exponentially: an `assigner` in a loop that
  appends or extends a variable with itself doubled it every round (memory
  with `extend`; CPU through shared children with `append`, where type
  inference walked the whole value). Assigner inputs read from a variable are
  now limited to 1,000,000 values and 128 levels of nesting, and type
  inference no longer descends into nested arrays.
- `template-transform` checked its 1 MiB output limit only after rendering,
  so a short loop over a large string could render gigabytes first. The
  render now writes into a capped buffer and stops at the limit.
- PDF extraction: the decompression budget (`max_decompressed_bytes`) could be
  bypassed, letting a small uploaded PDF make the parser allocate gigabytes.
  Only `FlateDecode` streams were measured, by a text scan that missed a
  stream whose dictionary held a nested `DecodeParms` dictionary after
  `/Filter`, or had whitespace before `stream`, or had a bad zlib header
  (the parser then retries as raw deflate). `LZWDecode`, filter chains,
  PNG-predictor row buffers (sized from `/Columns`) and encrypted documents
  were not measured at all. Streams are now decoded the way the parser
  decodes them, with every filter it supports, both before loading and on
  the parsed document before text is extracted.
- `{{#…#}}` variable templates parsed in quadratic time: every `{{#` searched
  the rest of the text for `#}}`, so a 900 KB string of `{{#` took minutes
  (in a workflow document, or at run time in conditions and list filters).
  The search now stops at the longest possible placeholder.

## [0.4.0] - 2026-11-20

Evaluation. `graphrt eval` runs datasets against a workflow with deterministic,
trajectory, retrieval and judge assertions (a judge is an ordinary graphrt
workflow), trials with pass@k / pass^k, baselines, judge calibration and CI
gates; the `replay` provider makes it deterministic. `graphrt serve` scores
sampled production runs online, takes human feedback and exports scores as
OpenTelemetry `gen_ai.evaluation.result` events. Spans now follow the
OpenTelemetry GenAI semantic conventions, with presets for Langfuse, LangSmith,
Braintrust, Opik, Phoenix and MLflow. Also end-user JWT verification and
per-user rate limits for `serve`. Contains breaking changes (see
**Changed**).

### Added

- Online evaluation: `graphrt serve --evaluators <file>` (cargo feature
  `online-eval`, on by default, not in the IoT build) scores a deterministic
  sample of finished runs with the assertions of `graphrt eval` that need no
  expected answer (`judge` workflows, `regex`, `contains*`, `starts-with`,
  `is-json`, `json-schema`, `latency`, `tokens`, `trajectory:*`), validated at
  startup. Evaluators filter on workflow, run status, tags and metadata;
  sampling hashes the run id with the evaluator name. Runs are queued after
  their response to a bounded pool (`concurrency`, `queue`); a full queue
  drops and counts (`graphrt.eval.dropped`). Without `--evaluators` nothing
  runs and runs pay only an empty `Option` check (serve throughput within
  noise). Scores, online evaluation, presets and the uploader add about
  98 KiB to the default min-size binary and nothing to the IoT build. `graphrt_eval::online` holds
  the config, sampling and evaluation; `examples/evals/online` replays the
  reference judges offline. See docs/evals.md#online-evaluation.
- Run scores (cargo feature `scores`): `GET /v1/runs/{id}/scores`, and
  `POST /v1/runs/{id}/feedback` for human feedback `{name, value, comment?,
  user?}` (number, boolean or text values). Scores are stored next to the run
  (`runs/<id>/scores.json`, or in memory, bounded by `--max-runs` and the TTL)
  with deterministic ids, so a repeated score replaces the earlier one. With
  `--verify-jwt`, an end user's token may give feedback on the user's own runs
  only, as that user.
- `evaluate {name}` spans: every score (online, human, and each assertion of
  `graphrt eval`) becomes a span in the evaluated run's trace, under its root
  span, with a `gen_ai.evaluation.result` event (`gen_ai.evaluation.name`,
  `.score.value`, `.score.label`, `.explanation`), plus a `graphrt.eval.score`
  histogram by evaluator. Names live in `graphrt_otel::semconv`.
- Vendor presets: `--otel-preset <name>` (or `GRAPHRT_OTEL_PRESET`) for
  `langfuse`, `langsmith`, `braintrust`, `opik`, `phoenix` and `mlflow` fills
  the traces endpoint, auth and routing headers (Langfuse Basic auth and
  `x-langfuse-ingestion-version: 4`, `x-bt-parent`, `x-mlflow-experiment-id`...)
  and resource attributes (`opik.project_name`, `openinference.project.name`)
  from each vendor's own environment variables, and turns the metrics push off.
  Small static tables in `graphrt_otel::preset`.
- `graphrt serve --langfuse-scores` (cargo feature `langfuse`) uploads online
  and human scores to Langfuse's `/api/public/scores` with the run's trace and
  root observation ids and the score's deterministic id, through the egress
  policy, with retries.
- `graphrt eval --otel` exports one trace per test run with
  `langfuse.experiment.*` attributes (a Langfuse experiment over OTLP; with
  the Braintrust preset and `BRAINTRUST_PARENT=experiment_id:<id>`, a
  Braintrust experiment) and an `evaluate` span per assertion. It used to
  ignore `--otel`.
- `graphrt-otel`: `EventTracer::with_span_attributes`, `with_root_attributes`
  and `with_root_span_id`; `TraceId::from_hex` / `SpanId::from_hex`;
  `OtelConfig::export_metrics` and `preset`. `graphrt-eval`:
  `EngineTarget::engine` and `env`.
- `graphrt serve --verify-jwt INPUT` (cargo feature `jwt`, on by default)
  verifies the token of a header-mapped input as a JWT: `ES256` / `RS256` keys
  from a JWKS (`--jwt-jwks-url`, refreshed in the background and on unknown
  `kid`) and/or an `HS256` secret (`--jwt-secret-env`), with `exp`, `nbf`,
  `--jwt-issuer` and `--jwt-audience` checks and a required `sub`. A valid
  token may start runs (`POST /v1/workflows/{name}/runs` only, of workflows
  that declare the input; others are `403`) without the API key and sets
  `sys.user_id` and the run's `user_id` (record and spans, replacing the
  body's `user_id`); an invalid one is `401`. `--user-rate-limit N`
  allows N runs per minute per `sub` (`429` with `Retry-After`). The server
  refuses `--verify-jwt` on a non-loopback address without an API key. No new
  crates; about 33 KiB of binary.
- `examples/supabase-chatbot`: a multi-user chatbot backend for apps signed in
  with Supabase Auth: agent with the supabase plugin in `user_rpc` mode and
  `tool_context`, memory from `sys.history`, a sample schema with RLS and an
  isolation test, a distroless container and Fly.io / Cloud Run / VPS notes.
- `graphrt serve --input-header INPUT=HEADER` maps a request header (leading
  `Bearer ` stripped) to a secret start input of new, streamed and resumed
  runs, so an app can send a user's JWT next to the serve API key. The value is
  masked everywhere and never stored; resumes must send the header again. A
  missing header for a required input is `401`, the same input in the body
  `400`, and a non-`secret` declaration fails at startup.
- `agent_thought` progress events carry `streamed` (whether the turn's text
  was streamed).
- docs/serving.md documents the SSE format, the `response` event and how
  retry / `on_error` policies hold back live answer text.
- `agent` node `tool_context`: per-run values (e.g. the end user's JWT) sent
  to one provider's tools beside the arguments, as a new `context` field of
  the plugin protocol's `tool.call` (`{"secrets": {name: string}}`). Only
  plugins with `permissions.secrets` that the operator trusts receive it;
  other providers fail the node with `tool_context_denied`. The values are
  never shown to the model or recorded, and are masked in tool results,
  logged arguments and node errors. Hosts announce the `tool_context` feature
  in `initialize`.
- Plugin SDKs pass the context as the tool handler's second argument
  (TypeScript `(args, context)`, Python `(args, context)` for two-parameter
  handlers, Rust `ToolCall::context`); existing handlers keep working.
- `NodeContext::observe_secret` lets a node register plaintext it handles as a
  run secret, so later node error messages are scrubbed.
- OpenTelemetry: agent tool calls are `execute_tool {tool}` child spans
  (`gen_ai.tool.name`, `gen_ai.tool.call.id`, error status for failed or denied
  calls); `knowledge-retrieval` nodes are `retrieval` spans with
  `gen_ai.retrieval.top_k`; `gen_ai.provider.name`, `gen_ai.agent.name` and
  `gen_ai.response.finish_reasons`.
- OpenTelemetry content capture follows `OTEL_INSTRUMENTATION_GENAI_CAPTURE_CONTENT`
  (`NO_CONTENT` default, `SPAN_ONLY`, `EVENT_ONLY`, `SPAN_AND_EVENT`). With it on,
  the run span carries the run input and output (`graphrt.run.input` /
  `output` and `langfuse.observation.input` / `output`), model spans
  `gen_ai.system_instructions` and `gen_ai.input.messages` /
  `gen_ai.output.messages` as structured values, tool spans their arguments and
  result, retrieval spans the query and document ids. Values stay masked and
  capped at 4 KB.
- `graphrt_core::node::CaptureContent` service: when registered (the CLI does so
  while content capture is on), `llm` nodes report their rendered messages as
  `model_request` progress, agents add result text to `tool_result` progress and
  `knowledge-retrieval` adds its `query` to the node metadata. Nothing extra is
  built without it.
- `POST /v1/workflows/{name}/runs` accepts `metadata`, `session_id`, `user_id`
  and `tags`; they are stored on the run record and stamped on every span
  (`session.id`, `user.id`, `gen_ai.conversation.id`, `langfuse.session.id`,
  `langfuse.user.id`, `langfuse.trace.tags`, `langfuse.trace.metadata.*`).
  `graphrt run` gets `--session-id`, `--user-id`, `--tag` and `--metadata`.
- `RunRecord` gains `trace_id` and `span_id` (root span of the latest traced
  execution), `metadata`, `session_id`, `user_id`, `tags`, and `inputs`, kept
  (secrets masked) only with the new `graphrt serve --store-inputs`.
- `graphrt-otel`: `semconv` module with every attribute name, `CaptureMode`,
  `RunContext`, `EventTracer::{capture, with_context, content_limit,
  root_span_id}`, `Span::is_run_root`, `AttrValue::Structured`.
- docs/observability.md: setups for Langfuse v4, Phoenix, Opik, MLflow,
  LangSmith and Braintrust.
- `graphrt eval <file.eval.yaml>`: evaluate a workflow against test cases and
  gate CI on the pass rate. Eval files use Promptfoo's `tests` / `assert` /
  `defaultTest` shape plus JSONL datasets; assertions cover outputs (`equals`,
  `contains` and its variants, `regex`, `starts-with`, `is-json`,
  `json-schema`, `transform` paths), `latency` and `tokens` budgets, agent
  trajectories (`trajectory:tool-used`, `tool-sequence`, `tool-args-match`,
  `step-count`, from the run's tool-call events) and retrieval quality
  (`retrieval:recall-at-k`, `precision-at-k`, `mrr`), each negatable with
  `not-` and weighted (`weight: 0` reports only). The workflow is compiled
  once and tests run in-process and concurrently (`-j`), with `--filter`,
  `--trials` (alias `--repeat`), per-test `--timeout-ms`, `--output` JSON
  results (report `schema_version: 2`) and `--junit` XML. A failed gate exits
  with the new exit code 5 (`--fail-exit-code`). Feature `eval`, on by
  default; not in the small-device build. See [docs/evals.md](docs/evals.md).
- LLM judges as graphrt workflows: `{type: judge, workflow: judges/x.yaml}`
  runs the judge on the test's `output`, `vars`, `expected`, retrieved
  `contexts` and tool `trajectory` (plus `inputs`), and reads `verdict:
  pass|fail|unknown` or a 0..1 `score` with `reasoning`. `unknown: fail`
  (default) or `exclude` (reported, not scored or gated). Each judge is
  compiled once and runs inside its test under `-j`; its workflow fingerprint,
  verdict, reasoning and tokens are recorded with the result
  (`summary.judge_usage` totals them). `--judge-model PROVIDER/NAME` overrides
  the judges' models; `--model` never does.
- `examples/evals/judges`: reference judges for faithfulness, answer
  relevance, goal success and refusal (binary, single criterion, with an
  `unknown` option) and a System One refusal judge; `examples/evals/judged`
  runs them offline on a RAG workflow from replay cassettes.
- `--trials N`: per test case unbiased pass@k (`1 - C(n-c,k)/C(n,k)`) and
  pass^k (`C(c,k)/C(n,k)`) in `cases` and `summary.trials`;
  `gate: {pass_hat_k, k}` gates on the mean pass^k.
- `--baseline results.json`: compare with an earlier `--output` file; metric
  means and per-test pass rates regress only beyond `gate.baseline`
  tolerances (`tolerance` 0.05, `test_tolerance` 0, per-metric `metrics`),
  improvements and changed judge fingerprints are reported, and any regression
  fails the gate.
- Judge calibration: a suite with `calibration:` evaluates a judge workflow
  against human labels in `expected` (new `verdict` assertion) and reports
  agreement, TPR, TNR, Cohen's kappa and the confusion matrix, with
  `min_kappa` / `min_tpr` / `min_tnr` gates (`examples/evals/calibration`).
- `gate.failures` in the JSON results and `gate: FAILED (...)` on the
  terminal name every unmet gate condition.
- `graphrt-eval` crate: the same harness as a library, for `cargo test`, with
  an `Assertion` trait and registry for custom assertion types, a
  `JudgeLoader` for `judge` assertions, and the `stats` (pass@k, pass^k,
  agreement), `baseline` and `calibration` modules.
- `kind: replay` providers: serve model responses from recorded cassettes
  (keyed by a hash of the normalized request, streamed delta by delta), record
  them from an `upstream` provider (`mode: record`), or both (`mode: auto`,
  a response cache). `GRAPHRT_REPLAY_MODE` overrides the mode. Works with
  `eval`, `run` and `serve` (`--providers`). Feature `replay` of graphrt-llm
  and graphrt-cli.
- `schema/eval-v1.schema.json`: JSON Schema of eval files.
- `examples/evals`: offline suites for the hello and branching workflows, an
  agent judged on its tool trajectory from committed cassettes, and
  retrieval metrics over a committed knowledge store.

### Changed

- **Breaking:** OpenTelemetry span names: the run span is `invoke_workflow {workflow}`
  (was `workflow {workflow}`) with `gen_ai.operation.name=invoke_workflow`, and
  is kind `INTERNAL` unless it continues a caller's `traceparent` (then
  `SERVER`, as before); model nodes are `chat {model}` (was the node title,
  now in `graphrt.node.title`); agents are `invoke_agent {title}` with
  `gen_ai.operation.name=invoke_agent` (was `chat`).
- **Breaking:** `system-one` spans report `gen_ai.operation.name=chat` (was the non-standard
  `classify`, now `graphrt.operation.kind=classify`).
- **Breaking:** `gen_ai.system` is deprecated in favor of `gen_ai.provider.name`; both are
  emitted for this release, `gen_ai.system` will be removed in the next.
- **Breaking:** `tool_call` / `tool_result` progress no longer appear as span events on the
  agent span (they are `execute_tool` spans); `model_request` progress never
  becomes a span event.
- **Breaking:** `graphrt-otel` API: `OtelConfig::capture_content: bool` is replaced by
  `OtelConfig::capture: CaptureMode`; `AttrValue` is `#[non_exhaustive]`;
  `RunRecord` and the CLI's `ServiceOptions` have new public fields (construct
  them with `RunRecord::running` / `..Default::default()`).
- `agent` streams the text of every turn token by token, including turns that
  may still call tools, so the final answer of a tool-using agent no longer
  arrives as one chunk after the model finished. Tool-call arguments are never
  streamed as text. Text a turn streams before its tool calls (a preamble such
  as "Let me check.") is now part of the `text` output, separated from later
  text by a blank line, so the streamed text always equals `text`.
  `stream_tool_turns: false` restores the previous behaviour.
- **Breaking (Rust API):** `ToolRuntime::call` takes a third argument,
  `&ToolCallContext` (pass `ToolCallContext::empty()` when there is nothing to
  send), and `ToolRuntime::accepts_secrets` (default `false`) was added.
  `graphrt_plugin_sdk::ToolCall` has a new `context` field.

### Fixed

- Plaintext of secret-typed `conversation` variables is now scrubbed from node
  error messages, like other secrets.
- The OTLP exporter no longer drops a run's root span when its queue is full;
  several backends hide or discard every span of a trace without its root.
- `graphrt serve` keeps keep-alive connections usable after responses sent
  before the request body was read (`401`/`403` auth, `429` rate limits, `415`,
  `413`): the unread body is drained (up to `--max-body-bytes`, at most 2 s),
  or the response says `Connection: close`. Pooling clients such as Dart's
  `http.Client` no longer fail their next request with "Broken pipe".
- `examples/supabase-chatbot/tests`: end-to-end security test (real
  `graphrt serve`, supabase plugin in `user_rpc` mode, PostgREST and Postgres,
  a scripted hostile model) proving user A cannot reach user B's rows and that
  prompt injection cannot call functions outside the allowlist or reveal the
  user's JWT; `tests/run.sh` runs it with the smoke test. New guide
  [docs/chatbot-supabase.md](docs/chatbot-supabase.md) and a docs index.

## [0.3.2] - 2026-11-20

Telemetry fix and the project's collector endpoint in release builds.

### Changed

- Release binaries, the Homebrew formula and the container image report to
  the project's collector (`graphrt-telemetry.bimapangestu280.workers.dev`)
  once a user opts in with `graphrt telemetry enable`; still off by default.

### Fixed

- Telemetry: the daily report of a short command such as `graphrt run` was
  lost. The background thread claimed the day and removed its counts, then the
  process exited before the request finished, so nothing arrived and nothing
  was retried (only long-running `serve` delivered reports). A finishing
  process now waits for that once-a-day report, at most the 5-second send
  timeout. Telemetry is opt-in and no released binary had an endpoint, so no
  user data was affected.

## [0.3.1] - 2026-11-20

Loading large workflows is fast again. 0.3.0's strict validation built every
node and checked every node config twice, and re-parsed the document for source
positions even when it was clean: `graphrt run` / `validate` on a 1,000-node
workflow took ~54 ms instead of 0.2.0's ~14 ms. No behaviour changes; errors
are reported exactly as in 0.3.0.

### Added

- The iOS sample app is verified on a physical iPhone (iOS 18.3); its README
  has the device build, install and launch steps.
- Plugin SDKs 0.2.0 on PyPI and npm (`graphrt-plugin`): tool handlers can
  return images (`tool_images`), as shipped in graphrt 0.3.0.

### Changed

- Every crate now declares Rust **1.89** as its MSRV (was 1.85 for most). The
  declaration was wrong, not the code: `graphrt-core`'s default `yaml` feature
  has needed 1.89 since 0.2.0 through `serde-saphyr` 2, and the CLI, FFI and
  RAG crates already declared it. The MSRV CI job (and `scripts/ci-local.sh`)
  now checks the whole workspace on 1.89.
- Validation compiles a clean document from the nodes it already built and
  checked, instead of building and checking them again in `Graph::build`.
- Source positions are computed only when there is something to report.
- `Graph::fingerprint` is computed on first use and cached: only snapshots, run
  records and traces need it. Values are unchanged.
- `graphrt run` on a 1,000-node chain (macOS arm64, `min-size` build): 0.3.0
  55 ms, 0.3.1 16 ms, 0.2.0 15 ms.

## [0.3.0] - 2026-11-19

Workflow format v1 frozen with a JSON Schema and located, collected validation
errors; webhook triggers; opt-in anonymous telemetry; plugins installable by
name from the plugin catalog; a security review with fixes (most also shipped
as 0.2.1); Android and iOS sample apps; a comparison against LangGraph; and
another round of engine, LLM-path and server speedups. Contains breaking
changes to the workflow format and the Rust API (see **Changed**).

### Added

- `graphrt serve --webhooks <file>`: webhook triggers. `POST /v1/hooks/{hook}`
  starts an async run of the hook's workflow from any JSON body and answers
  `202` with the run id. Bodies map to inputs by JSON Pointer and header
  (`inputs`, `headers`) or pass whole (`body_input`, default `body`).
  Optional HMAC-SHA256 signature checks in the GitHub, Stripe, Slack, generic
  or graphrt formats, compared in constant time, with a replay window for the
  timestamped ones; secrets from the environment, `--env-file` or a file.
  An idempotency key header (default `Idempotency-Key`) maps redeliveries to
  the first run, durably with `--store`. Deliveries share `--max-body-bytes`.
  `GET /v1/hooks` lists the hooks. See docs/serving.md.
- Webhook completion callbacks (`callback`): a signed
  (`X-Graphrt-Signature: t=..,v1=..`) JSON result POSTed when the run
  succeeds, fails, aborts or pauses, through the HTTP egress policy (private
  networks refused unless `--allow-private-network`, no redirects), retried
  with exponential backoff on network errors, `408`, `429` and `5xx`.
- Opt-in anonymous usage telemetry for the `graphrt` binary (`telemetry`
  feature, in the default set). Off by default; on only after
  `graphrt telemetry enable` or `GRAPHRT_TELEMETRY=1`, and always off with
  `DO_NOT_TRACK`, in CI, or without an endpoint (`GRAPHRT_TELEMETRY_URL` at
  build or run time). At most one report a day, sent from a background
  thread with a 5 s timeout: a random install id, version, OS/arch,
  features, build (`cli`/`docker`) and per-day counts of runs and `serve`
  requests, aggregated in `telemetry.json` in the user config directory.
  `graphrt telemetry status` prints exactly what would be sent. Not in the
  embedded or FFI libraries. See docs/telemetry.md.
- `tools/telemetry-collector/`: a Cloudflare Worker + D1 collector for those
  reports (strict payload validation, no IP addresses stored, schema, wrangler
  config template, weekly-active-installs and daily-runs queries). Not
  deployed.
- Workflow format v1 is frozen, with a JSON Schema (draft 2020-12):
  `schema/workflow-v1.schema.json`, one `oneOf` branch per node kind keyed on
  `type`, built from the node catalog. `graphrt schema` prints the schema for
  the node kinds in the running build, including plugins; the examples carry a
  `# yaml-language-server: $schema=...` header. Editor setup (VS Code YAML,
  JetBrains) and the stability promise are in `docs/workflow-format.md`.
- Validation reports every problem at once: `graphrt validate` and `run` show
  rustc-style errors with `file:line:column`, a source snippet, the document
  path (`graph.nodes[1].template`) and "did you mean" suggestions for field
  names, node types, node ids in edges, parents and selectors, and edge
  handles. `graphrt validate --format json` prints a machine-readable report.
  Library: `graphrt_core::validate::validate_text`, `Diagnostic`,
  `source_map::SourceMap`, `doc_schema::workflow_schema`,
  `Registry::descriptor_ref`, `Node::branch_handles`, `ConfigError::field`.
- `x-` keys (document, `graph`, nodes, edges) are free for tools and ignored.
- Tools can return images that the `agent` node shows to the model, enabling
  vision loops such as computer use (screenshot, then click by coordinates).
  `ToolOutput` gains `images` (`ToolImage::Base64 {media_type, data_base64}` or
  `ToolImage::Url`), checked against `check_images` (4 per result, 5 MiB each,
  png/jpeg/webp/gif, https URLs). Anthropic, Gemini 3+ and Bedrock Claude/Nova
  receive them inside the tool result; OpenAI-compatible servers and other
  models get them in a user message right after the tool results. New agent
  option `keep_tool_images` (default 3, `null` for all) keeps only the latest N image-bearing results.
  Plugin protocol: `tool.call` results accept `images`, and `initialize`
  announces `features: ["tool_images"]`; the Python, TypeScript and Rust SDKs
  send images only to hosts that announce it. MCP image blocks are forwarded
  too. See `docs/tool-images.md`.
- `graphrt plugin install <name>[@version]` installs a plugin from the
  graphrt-plugins catalog (`index.json` of its `catalog` release, or
  `--index <url|path>` / `$GRAPHRT_PLUGIN_INDEX`): the latest version or the
  exact one, downloaded over https only with a timeout and a size cap, checked
  against the catalog's sha256, extracted with absolute paths, `..`, symlinks,
  hard links and device files refused, then installed like a local directory
  (manifest validation and checksums included). The plugin's `status` and
  `tos_risk` are printed; anything but status `stable`/`beta` with ToS risk
  `none`/`low`/`medium` needs `--yes`, including unlabelled entries and
  unrecognised labels. A directory with the same name in the current directory still wins.
- `graphrt plugin search [query]`: catalog plugins with their latest version,
  status and a one-line description.
- `docs/plugin-manifest.md`: a versioned specification of the plugin manifest
  (every field with its type, default and constraints, the validation rules
  and a compatibility policy for `protocol_version`), and a JSON Schema for
  manifests, `docs/schemas/plugin-manifest.schema.json`, tested against the
  example, fixture and scaffolded manifests and against the parser itself.

### Changed

- **Breaking:** `graphrt_core::tool::ToolOutput` has a new `images` field and derives
  `Default`: struct literals must add `images: Vec::new()` or
  `..ToolOutput::default()` (`ToolOutput::text` / `ToolOutput::error` are
  unchanged). `graphrt_plugin_sdk::ToolResult` likewise gains `images`.
- **Breaking:** unknown fields are errors in v1 documents: at the document, `graph`,
  node, edge, `retry`, `on_error` and variable-declaration level, and in node
  configs whose catalog schema is closed (`additionalProperties: false`; all
  built-in kinds, as `catalog::schema::object` now produces). Plugin configs
  with open schemas are unaffected; `schema::open_object` builds one.
  Required config fields from the catalog schema are enforced (for example a
  `template-transform` without `template`). The import layout (top-level
  `workflow`/`app`, `data`-wrapped nodes) stays lenient.
  *Migration:* run `graphrt validate` and fix what it reports; move tool
  metadata to `x-` keys.
- **Breaking:** `version` must be `"1"` (or `1`) or absent. *Migration:* set
  `version: "1"`.
- **Breaking:** edge handles are checked: an edge must use a handle the source node can
  select (`source` for non-branch nodes; case ids and `false` for `if-else`;
  class ids; action ids; a plugin's fixed handles). Non-branch nodes used to
  follow edges with any handle. `fail-branch` edges on nodes without that
  strategy are a warning (never taken). *Migration:* use `source` or the
  node's handle.
- **Breaking:** reserved names: top-level `imports`, `inputs`, `outputs`, `triggers`,
  `metadata`, `requires`, `subgraphs`; node-level `disabled`, `cache`,
  `metadata` (plugin configs cannot use them either).
- **Breaking:** `human-input`: the request expiry is `expire_after_ms` (pause data still
  reports `timeout_ms`). A config `timeout_ms` was always taken as the node's
  per-attempt timeout and never reached the node. *Migration:* rename it.
- **Breaking:** loop variables are `{name, type, input_type, value}`; `label`,
  `var_type` and `value_type` (which meant the input source, unlike every
  other `value_type`) still work as deprecated aliases.
- **Breaking:** API: `NodeDoc` has a `strict` field; `ConfigError` has a `field` field;
  `DocumentError::Field`; `GraphError::{MissingNode, MissingParent,
  UnknownReference}` carry a `suggestion`, new `GraphError::{InvalidField,
  UnknownHandle}`. `graphrt validate` takes `--format`; `CliError` has
  `preformatted`.
- **Breaking** (`graphrt-core`): `Event::NodeChunk::field` is an `Arc<str>`
  instead of a `String`, so a streamed chunk no longer allocates its field
  name. Serialized events are unchanged. New `NodeContext::chunk_shared(&field,
  text)` streams under a name the node keeps in an `Arc<str>`;
  `NodeContext::chunk(&str, text)` keeps its signature (and allocates the name
  per chunk). Migrating: compare with `field.as_ref() == "text"`, use
  `field.to_string()` where a `String` is needed, and `.into()` when building
  the event.
- **Breaking** (`graphrt-core`): `ResponseChunk::node_id` is an `Arc<str>`
  instead of a `String` (shared with the graph instead of copied per chunk).
  Migrating as for `NodeChunk::field`. New `ResponseAssembler::push_into(&event,
  &mut out)` appends to a caller-owned buffer; `push` is unchanged.
- **Breaking** (`graphrt-llm`): `collect`'s callback receives each `ChatDelta`
  by value (`FnMut(ChatDelta)`, was `FnMut(&ChatDelta)`), after the delta was
  added to the response, so streamed text can be moved into a chunk instead of
  copied. Closures that ignore the delta (`|_| {}`) compile unchanged; others
  match on the owned delta instead of a reference.
- **Breaking** (`graphrt-llm`): `nodes::common::PromptTemplate::messages`
  returns `&[PromptMessage]` instead of `Vec<&PromptMessage>`. New helpers
  `nodes::common::finish_reason_value` and `StreamField::shared`.
- **Breaking:** Node outputs and pool namespaces use the new `graphrt_core::Variables` map
  (keys are `graphrt_core::VarName`) instead of `IndexMap<String, Value>` /
  `IndexMap<Arc<str>, Value>`. It is a reference-counted, insertion-ordered
  flat map: cloning is a reference-count bump, so a node's outputs become its
  pool namespace and its event payload without being copied. Affected:
  - `NodeOutput::outputs` is `Variables`; `NodeOutput::with` takes
    `impl Into<VarName>` (string literals, `String`, `&String`, `Arc<str>`).
  - `Event::NodeSucceeded::outputs` and `Event::NodeFailed::outputs` are
    `Variables` (same JSON).
  - `VariablePool::namespace()` returns `Option<&Variables>` and
    `VariablePool::set_outputs` takes `&Variables`.

  Migration: most code compiles unchanged, since `Variables` has the familiar
  `get`, `insert`, `remove`, `iter`, `keys`, `values`, `len`, `contains_key`,
  `extend` and `collect()` API. Iteration yields `(&str, &Value)` instead of
  `(&String, &Value)`; use `.to_owned()` where a `String` is needed. Pass a
  non-`'static` `&str` name as `name.to_owned()`. `outputs.insert("x".into(), v)`
  becomes `outputs.insert("x", v)`. Convert with `Variables::from(index_map)`,
  `variables.to_index_map()` or `IndexMap::from(variables)`. Indexing a missing
  name (`outputs["x"]`) yields `Value::Null` instead of panicking. `remove`
  keeps the order of the remaining entries (like `IndexMap::shift_remove`).
- Plugin SDKs (Python, TypeScript) answer `message_too_large` instead of
  writing a reply line above the host's `max_message_bytes`, which used to
  break the connection.
- Engine, second round (shared outputs map, batched commits, one clock read
  per node, faster ids, direct template variables). Benchmark harness, Apple
  M3 Pro, against the first round below (p50, median of 21 alternating runs on
  a shared machine): 1,000-node chain 0.63 -> 0.40 µs per node, 1,000-way
  fan-out 0.99 -> 0.52 µs, 100-way fan-out 0.79 -> 0.46 µs, template chain
  1.35 -> 1.00 µs, branches 0.60 -> 0.44 µs, parallel iteration 1.25 -> 1.03
  µs, loop x iteration 1.20 -> 1.00 µs; allocations per node 9.1 -> 4.1 (noop
  chain), 10.9 -> 5.4 (fan-out), 16.7 -> 11.0 (template chain). Concurrent
  instant LLM runs (median of 15): 239k -> 282k runs/s at 1,000 in flight,
  206k -> 230k at 100; runs bound by a 50 ms model are unchanged.
- Engine: a node's outputs become its pool namespace and its `NodeSucceeded`
  payload without being copied (see **Changed**), string-literal
  output names no longer allocate, and namespace lookups scan a few entries
  instead of hashing with SipHash.
- Engine: nodes that have already finished are committed together before new
  nodes start. In a wide fan-out every commit used to copy the namespace table
  and a shard because a freshly started sibling held a snapshot of it; a batch
  of completions now shares one copy.
- Engine: the clock is read about once per node instead of twice. The time a
  finished node already read is reused for the next node's start and for any
  nodes skipped in the same step, and a batch of nodes started together shares
  one reading.
- Engine: execution ids are written as characters into a reused per-thread
  buffer, which drops the UTF-8 validation pass each id needed (same format).
- `template-transform`: string, number, boolean and null variables are handed
  to the template directly (a string shares its allocation) instead of
  through serde; other values still go through serde, which masks secrets.
- Engine: fewer allocations and less work per node execution. Node task
  futures are stored unboxed and are less than half their former size (584 ->
  264 bytes); a node that runs alone (chains, fan-ins) is polled without a
  `FuturesUnordered` task; the clock is read once per node start instead of
  twice; pool namespace lookups use a keyed FxHash-style hasher instead of
  SipHash; output names are shared across commits through a per-node cache
  (since replaced by `Variables`, whose literal names never allocate);
  the root pool's shards are sized from the graph. `template-transform`
  resolves its variables when the template reads them instead of building and
  converting a map per render. Benchmark harness, Apple M3 Pro, same machine
  before and after (p50, median of 11 runs): 1,000-node chain 0.74 -> 0.56 µs
  per node, 1,000-way fan-out 0.93 -> 0.86 µs, template node 1.38 -> 1.06 µs;
  allocations per node 12.2 -> 9.1 (noop chain), 13.1 -> 10.9 (fan-out),
  23.8 -> 16.7 (template chain). Concurrent instant LLM runs are unchanged
  (~285k runs/s at 11 workers): their cost is outside the per-node path.
- LLM path: fewer allocations and copies per model call and per streamed
  chunk. Chunks share their field name and move the provider's text instead
  of copying it; the `llm` node renders its prompt into one pre-sized message
  list, builds `usage` directly, moves the answer out of the response and
  builds its metadata once per node. Instant mock model, 10 chunks, Apple M3
  Pro (11 cores), against 7444368: 133 -> 103 allocations per run;
  -13% instructions per run (sequential and with 1,000 runs in flight);
  sequential latency 6.5 -> 5.8 µs. Throughput of runs whose events are
  discarded (`run_to_end`) is unchanged at 11 workers (~265k runs/s at 100 in
  flight, ~290k at 1,000): with the macOS system allocator it is bound by the
  allocator and by the efficiency cores, not by this work.
- `ResponseAssembler`: no allocation per chunk on the streaming path (stream
  buffers looked up by `&str`, template parts borrowed, only referenced
  outputs copied), and `push_into` lets consumers reuse one chunk buffer.
  Instant LLM run consumed through the assembler: 253 -> 161 allocations, -25%
  instructions, time to first answer chunk 11.1 -> 9.2 µs, concurrent runs
  +24% (161k -> 200k runs/s at 100 in flight, 171k -> 214k at 1,000).
- `graphrt serve`: live events are shared as `Arc<Event>` between the run
  feed, the broadcast channel and SSE listeners instead of deep-copied, and a
  streaming run's 4,096-slot channel holds 8-byte slots instead of ~256-byte
  events (it was over 1 MiB per streaming request). LLM workflow against a
  local instant OpenAI-compatible endpoint, 50 connections, macOS: synchronous
  32.7k -> 35.8k req/s, streaming 16.3k -> 21.8k req/s, server RSS after 40k
  requests 120 -> 39 MiB. Static musl build in a 16 MiB, 1-CPU container
  with 8 streaming clients and the default `--max-runs`: the server was
  OOM-killed before (15.1 MiB peak even with `--max-runs 100`); it now peaks at
  13.8 MiB (7.0 MiB with `--max-runs 100`), streaming 2.2k -> 3.6k req/s.

### Deprecated

- Still accepted with a warning: `environment_variables`,
  `conversation_variables`, declaration `value_type`, node `parentId` /
  `container_id` / `iteration_id` / `loop_id`, `error_strategy` /
  `default_value`, `retry_config`, edge `sourceHandle` / `source_handle`.

### Fixed

- `http-request` `timeout: {connect, read, write}` in a document was silently
  dropped (the loader treated `timeout` as a node policy key), so documents'
  HTTP timeouts never applied.
- The generated Kotlin bindings (`bindings/kotlin`) did not compile: every
  `GraphrtException` variant declared a `message` field that clashes with
  `Throwable.message`. Kotlin now names the field `detail`
  (`crates/graphrt-ffi/uniffi.toml`); `Throwable.message` still carries the
  text, and Swift and Python are unchanged. The `bindgen-cli` feature now
  enables UniFFI's `cargo-metadata` so the generator reads that file.

### Security

- `code` node (JavaScript): a workflow could switch off the sandbox's memory
  and stack limits by asking for `limits.memory_bytes: 0` or
  `limits.stack_bytes: 0` (QuickJS reads zero as "unlimited"), and unbounded
  recursion then overflowed the native stack and aborted the whole process
  (for example `graphrt serve`). An operator stack ceiling above 16 MiB had the
  same effect, and one above the executor's thread stack (2 MiB on tokio's
  blocking pool) crashed the process too. Limits now have floors (1 MiB heap,
  64 KiB stack) and a 16 MiB stack ceiling, and JavaScript runs on a dedicated
  thread sized from the stack limit, so deep recursion is always a catchable
  `RangeError`. Also fixed in 0.2.1.
- `code` node (JavaScript): error messages thrown by scripts are truncated to
  8 KiB, so a script cannot push megabytes into events and run records; an
  operator time limit too large for the clock no longer panics; a long chain of
  promise jobs is bounded by the time limit between jobs as well.
- Python subprocess runner: the working directory is created fresh and
  owner-only (`0700`) instead of adopting an existing directory at the
  predictable temp path.
- Engine: node error messages are scrubbed of every secret the run has seen
  (`type: secret` env variables, secret-typed inputs, re-supplied resume
  secrets, secret outputs) before they reach `node_failed` / `node_retry` /
  `run_failed` events, `error_message` outputs of handled errors, the run store
  and OTel spans. Previously an error that echoed a key (a provider body such
  as "Incorrect API key provided: sk-...", an HTTP error snippet from an echo
  endpoint, an exception in code) was recorded verbatim. New public helpers in
  `graphrt_core::redact`. Also fixed in 0.2.1.
- LLM providers: error bodies of failed provider requests are scrubbed of the
  credentials the request carried (`Authorization`, `x-api-key`,
  `x-goog-api-key`, `api-key` headers, `key` query parameters) before they
  become error messages. OpenAI-compatible gateways and self-hosted servers
  often echo the full key. Also fixed in 0.2.1.
- `code` node: returned strings containing a secret input (`key`, or
  `"Bearer " + key`) are re-tagged as secrets, so they are masked in
  `node_succeeded` events, SSE, run records and snapshots while staying usable
  downstream; captured Python stdout is scrubbed. Previously they were stored
  in plaintext. Also fixed in 0.2.1.
- HTTP egress policy: also blocks the IPv4-translated form `::ffff:0:a.b.c.d`
  (judged by the embedded IPv4 address), the local-use NAT64 prefix
  `64:ff9b:1::/48`, Teredo `2001::/32` and the Azure WireServer address
  `168.63.129.16`. Also fixed in 0.2.1.
- OTel HTTP exporter: redirects are no longer followed, so vendor key headers
  cannot follow a redirect to another host.
- Bundles: `graphrt run/serve --bundle` extracted configs to a fixed,
  predictable directory in the shared temp dir and reused it if it existed, so
  another local user could pre-create it and plant symlinks or swap
  `providers.json` (e.g. pointing `base_url` at their server). Each invocation
  now extracts into a new owner-only (`0700`) directory. Signatures are checked
  with strict Ed25519 verification. Also fixed in 0.2.1.
- Plugins: `limits.max_message_bytes` is capped at 256 MiB; WebAssembly
  plugins get at most 4 tables of 100,000 elements (was 8 x 1,000,000), which
  lived outside the `memory_bytes` budget.
- `graphrt serve`: new `--max-active-runs` (default 256, `0` = unlimited)
  caps runs executing at once; further starts and resumes get `429`.
  Previously `"async": true` requests could start unlimited parallel runs
  (`--max-runs` only bounds kept records). Also fixed in 0.2.1.
- `graphrt serve` without an API key on a loopback address now accepts only
  loopback `Host` names (`localhost`, `127.0.0.1`, `[::1]`), blocking DNS
  rebinding from web pages; a non-loopback address without a key prints an
  explicit warning. Run store I/O errors no longer return server file paths to
  clients, and `top_k` on `/v1/knowledge/retrieve` is capped at 100. Also in
  0.2.0.
- `Debug` output of `OtelConfig` (OTLP headers) and the MCP `StdioConfig`
  (`env`) / `HttpConfig` (headers, bearer token) shows names only, never values.
- Docs: new [docs/security.md](docs/security.md) (sandbox limits, egress
  policy, masking guarantees and their limits, deployment knobs); SECURITY.md
  now has a threat model, explicit scope and supported versions (0.2.x, 0.3.x).
- Dependencies: `rusqlite` 0.40 -> 0.41 (bundled SQLite 3.54), fixing
  RUSTSEC-2026-0459 / CVE-2026-119375 (uninitialized page-cache memory read
  through a crafted database and `-wal` pair) in `graphrt-rag`'s `SqliteStore`.
  `graphrt-rag` now needs Rust 1.89. `paste` (unmaintained, build-time only, via
  candle) is acknowledged in `deny.toml`. Also fixed in 0.2.1.

## [0.2.1] - 2026-11-19

Security patch release for 0.2.0: sandbox limits that could be switched off,
secret plaintext in error messages and code outputs, more SSRF address forms,
unbounded concurrent runs and DNS rebinding in `graphrt serve`, predictable
temp directories, and a SQLite CVE. No breaking API changes; upgrading is
recommended for every 0.2.0 user.

Upgrade notes:
- **MSRV:** `graphrt-rag` now needs **Rust 1.89** (was 1.85), because the
  patched SQLite is only in `rusqlite` 0.41, which declares Rust 1.89. No
  `rusqlite` 0.40.x or `libsqlite3-sys` 0.38.x release carries the fix (the
  advisory lists `libsqlite3-sys >= 0.39.0` as patched, and that needs Rust
  1.88). `graphrt-ffi` enables `graphrt-rag` (with `sqlite`) through its
  default `rag` feature, so a default `graphrt-ffi` build needs Rust 1.89 too.
  `graphrt-cli` already needed 1.89; the other crates keep their MSRV.
- `graphrt serve` refuses new and resumed runs with `429 Too Many Requests`
  while 256 runs execute (`--max-active-runs`, `0` = unlimited).
- `graphrt serve` without an API key on a loopback address answers `403` to
  requests whose `Host` is not a loopback name. If you put a reverse proxy in
  front of such a server, set an API key or have the proxy forward a
  loopback `Host`.
- Plugin manifests asking for `limits.max_message_bytes` above 256 MiB are
  rejected.

### Security

- `code` node (JavaScript): a workflow could switch off the sandbox's memory
  and stack limits by asking for `limits.memory_bytes: 0` or
  `limits.stack_bytes: 0` (QuickJS reads zero as "unlimited"), and unbounded
  recursion then overflowed the native stack and aborted the whole process
  (for example `graphrt serve`). An operator stack ceiling above 16 MiB had the
  same effect, and one above the executor's thread stack (2 MiB on tokio's
  blocking pool) crashed the process too. Limits now have floors (1 MiB heap,
  64 KiB stack) and a 16 MiB stack ceiling, and JavaScript runs on a dedicated
  thread sized from the stack limit, so deep recursion is always a catchable
  `RangeError`. The `graphrt-code` `tokio` feature no longer changes behaviour
  and is kept for compatibility.
- `code` node (JavaScript): error messages thrown by scripts are truncated to
  8 KiB, so a script cannot push megabytes into events and run records; an
  operator time limit too large for the clock no longer panics; a long chain of
  promise jobs is bounded by the time limit between jobs as well.
- Python subprocess runner: the working directory is created fresh and
  owner-only (`0700`) instead of adopting an existing directory at the
  predictable temp path.
- Engine: node error messages are scrubbed of every secret the run has seen
  (`type: secret` env variables, secret-typed inputs, re-supplied resume
  secrets, secret outputs) before they reach `node_failed` / `node_retry` /
  `run_failed` events, `error_message` outputs of handled errors, the run store
  and OTel spans. Previously an error that echoed a key (a provider body such
  as "Incorrect API key provided: sk-...", an HTTP error snippet from an echo
  endpoint, an exception in code) was recorded verbatim. New public helpers in
  `graphrt_core::redact` (`redact_secrets`, `SecretSet`, `MIN_SCRUB_LEN`).
- LLM providers: error bodies of failed provider requests are scrubbed of the
  credentials the request carried (`Authorization`, `x-api-key`,
  `x-goog-api-key`, `api-key` headers, `key` query parameters) before they
  become error messages. OpenAI-compatible gateways and self-hosted servers
  often echo the full key.
- `code` node: returned strings containing a secret input (`key`, or
  `"Bearer " + key`) are re-tagged as secrets, so they are masked in
  `node_succeeded` events, SSE, run records and snapshots while staying usable
  downstream; captured Python stdout is scrubbed. Previously they were stored
  in plaintext.
- HTTP egress policy: also blocks the IPv4-translated form `::ffff:0:a.b.c.d`
  (judged by the embedded IPv4 address), the local-use NAT64 prefix
  `64:ff9b:1::/48`, Teredo `2001::/32` and the Azure WireServer address
  `168.63.129.16`.
- OTel HTTP exporter: redirects are no longer followed, so vendor key headers
  cannot follow a redirect to another host.
- Bundles: `graphrt run/serve --bundle` extracted configs to a fixed,
  predictable directory in the shared temp dir and reused it if it existed, so
  another local user could pre-create it and plant symlinks or swap
  `providers.json` (e.g. pointing `base_url` at their server). Each invocation
  now extracts into a new owner-only (`0700`) directory. Signatures are checked
  with strict Ed25519 verification.
- Plugins: `limits.max_message_bytes` is capped at 256 MiB; WebAssembly
  plugins get at most 4 tables of 100,000 elements (was 8 x 1,000,000), which
  lived outside the `memory_bytes` budget.
- `graphrt serve`: new `--max-active-runs` (default 256, `0` = unlimited)
  caps runs executing at once; further starts and resumes get `429`.
  Previously `"async": true` requests could start unlimited parallel runs
  (`--max-runs` only bounds kept records). `AppState::with_max_active_runs`
  sets it for embedders (default unlimited there).
- `graphrt serve` without an API key on a loopback address now accepts only
  loopback `Host` names (`localhost`, `127.0.0.1`, `[::1]`), blocking DNS
  rebinding from web pages; a non-loopback address without a key prints an
  explicit warning. Run store I/O errors no longer return server file paths to
  clients, and `top_k` on `/v1/knowledge/retrieve` is capped at 100.
- `Debug` output of `OtelConfig` (OTLP headers) and the MCP `StdioConfig`
  (`env`) / `HttpConfig` (headers, bearer token) shows names only, never values.
- Dependencies: `rusqlite` 0.40 -> 0.41 (bundled SQLite 3.54.1), fixing
  RUSTSEC-2026-0459 / CVE-2026-119375 (uninitialized page-cache memory read
  through a crafted database and `-wal` pair) in `graphrt-rag`'s `SqliteStore`.
  This raises `graphrt-rag`'s MSRV to Rust 1.89 (see the upgrade notes).
  `paste` (unmaintained, build-time only, via candle) is acknowledged in
  `deny.toml`.
- Docs: new [docs/security.md](docs/security.md) (sandbox limits, egress
  policy, masking guarantees and their limits, deployment knobs); SECURITY.md
  now has a threat model, explicit scope and supported versions.

## [0.2.0] - 2026-11-19

Knowledge bases you can manage from an app, in-process embeddings, small-device
serving, and a much faster engine and server. Contains breaking API changes
(see **Changed**).

### Added

- `graphrt serve --max-runs <n>`; see docs/serving.md for small-device numbers.
- Knowledge base API in `graphrt serve` (with `--knowledge`): list datasets and
  documents (paged), add or replace documents from text or uploaded files
  (`--max-upload-bytes`, default 16 MiB), inspect a document's chunks, delete
  documents, and test retrieval, all on the knowledge base the workflows use.
  Ingestion runs one request at a time to keep small devices responsive.
- Documents can be disabled and re-enabled (`PATCH .../documents/{document}`,
  `KnowledgeBase::set_document_enabled`): a disabled document keeps its chunks
  and stays disabled across re-ingestion, but no search returns it (memory,
  SQLite and Qdrant stores; reserved chunk metadata key `_disabled`).
- Parent-child chunking per dataset (`chunking: { max_chars, parent_max_chars }`
  in the knowledge config, `KnowledgeBase::set_chunking`): small children are
  embedded and searched, and retrieval returns each matching parent once,
  rebuilt from its children (nothing extra stored). `ChunkerConfig` gains
  `parent_max_chars` and `TextChunk` gains `parent` (**breaking** for struct
  literals); children carry `parent_index` metadata.
- Knowledge base datasets can be created and deleted at runtime:
  `GET /v1/knowledge/resources`, `POST /v1/knowledge/datasets` and
  `DELETE /v1/knowledge/datasets/{dataset}`, backed by
  `KnowledgeBase::{create_dataset, remove_dataset, dataset_details,
  resource_names, runtime_datasets}`. New datasets name a store, embedder and
  reranker declared in the knowledge config; they are saved next to it
  (`kb.datasets.json`) and recreated on start by `serve`, `run` and `kb`.
- `graphrt-rag`: `VectorStore::list_documents` (memory and SQLite stores),
  `DocumentSummary`, `KnowledgeBase::{list_documents, document_chunks,
  delete_document, is_managed}`, `RagError::Unsupported`; `IngestReport` is
  serializable.
- `graphrt-rag`: `LocalEmbedder` (feature `local-embed`), sentence embeddings
  computed in-process with candle on the CPU: no embedding server, API key or
  network once the model is cached. BERT-family models from Hugging Face
  (`sentence-transformers/all-MiniLM-L6-v2` by default; `intfloat/multilingual-e5-small`
  for Indonesian and other languages) or a local model directory. Configured as
  `embedders: { local: { type: local, model: ... } }`. On by default in
  `graphrt-cli` (feature `local-embed`, about +2.1 MiB).
- `graphrt-ffi`: the SQLite knowledge store is available on mobile, so bundles
  using `stores: { ...: { type: sqlite } }` load on Android and iOS
  (built and linked for Android arm64; iOS not built yet).
- `graphrt plugin install <git-url> --subdir <path>` installs a plugin from a
  subdirectory of a git repository, so monorepos with one plugin per directory
  (such as `graphrt-plugins`) work. Absolute paths, `..` and symlinks are
  rejected; only that directory is copied. Library: `graphrt-plugin` adds
  `install_from_git_subdir` (`install_from_git` is unchanged).
- `graphrt-core`: `Registry::register_lazily_described`, which builds a node
  kind's catalog descriptor only when it is first requested.
- `graphrt-cli`: optional `mimalloc` feature to replace the global allocator.

### Changed

- **Breaking** (`graphrt-rag`): clones of a `KnowledgeBase` share their
  datasets (so datasets created through one clone are visible to all);
  `KnowledgeBase::datasets` returns `Vec<DatasetInfo>` and `chunking` returns
  an owned `ChunkerConfig`.
- **Breaking** (`graphrt-core`): the `node_id` and `exec_id` fields of every
  `Event` variant are `Arc<str>` instead of `String`, so the engine shares the
  ids it already holds instead of allocating two strings per event (every
  streamed chunk included). Serialized events are unchanged. Migrating:
  compare with `node_id.as_ref() == "llm"` instead of `node_id == "llm"`, use
  `node_id.to_string()` where a `String` is needed, and `.into()` when building
  an event from a `String`.
- **Breaking** (`graphrt-core`): `GraphNode::{kind, title}` and the `kind` and
  `title` of `Event::NodeStarted` are `Arc<str>` (shared, not copied per
  execution). Serialized events are unchanged.
- **Breaking** (`graphrt-core`): run stores keep events as serialized JSON:
  `RunStore::append_events` / `events` take and return `Vec<StoredEvent>`
  (`Box<serde_json::value::RawValue>`), built with `event_to_stored`;
  `stored_event_type` reads an event's type. The stored text is identical to
  what `event_to_json` produced, so `GET /v1/runs/{id}/events` is unchanged.
- **Breaking** (`graphrt-http`): `HttpClient::client` and
  `HttpClient::manual_redirect_client` return `Result<&reqwest::Client, ClientError>`;
  the four underlying clients are built on first use. `ClientError` is `Clone`.
- Startup no longer loads the system trust store for HTTP clients a run never
  uses: LLM providers (`graphrt-llm`) and `graphrt-http` build their clients on
  the first request. `graphrt run hello.yaml` used to read every CA certificate
  six times (361 file opens, now 1).
- Built-in node kinds build their catalog descriptors lazily: node registry
  construction went from ~530 µs to ~7 µs.
- `template-transform` compiles its template once instead of on every run:
  ~20% less engine time per template node.
- Net effect, `graphrt run hello.yaml` (static musl binary, Linux arm64):
  10.1 ms -> 6.5 ms wall clock, 3.1 ms -> 0.6 ms user CPU.
- Fewer allocations per run and per node execution: a variable pool allocates
  its namespace shards on first write (an empty pool was 33 allocations, one per
  execution frame), namespace keys are reused instead of re-allocated on every
  write, node commits without variable writes skip the undo log, execution ids
  are written without `format!`, and `Arc<str>` ids are copied without going
  through `Display`. On the benchmark harness (Apple M-series, same machine
  before and after): 1,000 concurrent instant runs 63k -> 82k runs/s (+31%),
  per-node scheduling 1.55 -> 1.27 µs (noop chain) and 2.31 -> 1.57 µs (1,000-way
  fan-out), time to first streamed chunk overhead 14.5 -> 11.6 µs.
- Shared `Arc<str>` event ids (see **Changed**) took the same benchmark to
  94k runs/s (+49% over 0.1.0 in total), 1.06 µs per noop node and a 10.2 µs
  streaming overhead. The response assembler and the OpenTelemetry tracer key
  their maps by the shared ids too.
- Cheaper per-frame bookkeeping: index-keyed maps use a multiplicative hasher
  and are sized up front, and the scope's id set is built only when a node
  writes variables. Against 0.1.0 on the same machine: 0.87 µs per node on a
  1,000-node chain (was 1.55), 1.18 µs on a 1,000-way fan-out (2.31), 98k
  instant runs/s (63k); raw data in `bench/results/2026-11-1{8,9}-*`.
- `graphrt serve`: a run's 4,096-slot broadcast channel is created only when
  something subscribes to its events (it took ~30% of server CPU), and
  accepted connections set `TCP_NODELAY` (streamed responses no longer wait
  ~40 ms for a delayed ACK on Linux). Static musl, Linux arm64, 1 CPU:
  synchronous runs 2,875 -> 20,613 req/s, streaming 382 -> 3,392 req/s, async
  4,232 -> 20,499 req/s; macOS native synchronous 26k -> 46k req/s.
- Engine: fewer allocations per node execution (ids built on the stack,
  shared `Arc<str>` kind/title, outputs no longer copied into the pool), run
  events queued in a reusable buffer with an atomic waker instead of an mpsc
  channel, and stored events kept as JSON text (297 ns and 2.6 allocations per
  event, was 485 ns and 14.3). Per-node scheduling another 7-15% lower
  (0.73 µs on a 1,000-node chain).

### Fixed

- `graphrt serve` without `--store` kept every run (record and events) in memory
  forever: under a 32 MiB limit the server was OOM-killed after ~1,800 runs. The
  in-memory store now keeps at most `--max-runs` runs (default 1000), dropping
  the oldest finished runs first and always keeping running and paused ones.

## [0.1.0] - 2026-11-18

First public release: one small runtime that runs agentic AI workflows on a
laptop, a server, a container, the edge or a phone.

### Added

**Runtime (`graphrt-core`)**
- Executor-agnostic engine: runs are a `Stream` of events driven by polling, no
  thread pool. Concurrent branches, OR-joins with skip propagation, branch handles.
- Per-node retries with exponential backoff and provider `retry-after`, per-attempt
  timeouts and deadlines, step / time / nesting limits, real cancellation on abort.
- Error strategies: `fail`, `fail-branch`, `default-value`.
- Iteration (parallel or sequential, three error modes) and loop containers run
  as child frames; pause and resume work inside them.
- Pause / resume with JSON snapshots (human input, tool approval, external pause),
  graph fingerprint checks, secrets never persisted.
- Reference-counted values and copy-on-write variable pools; typed values with a
  dedicated secret type masked in every serialization path.
- Workflow documents in YAML or JSON (YAML 1.2 booleans), validated at build time:
  ids, scopes, cycles, entry nodes and every variable reference.
- Built-in nodes: start, end, answer, if-else (full operator set), template-transform
  (sandboxed Jinja with fuel), variable assigner / aggregator, list operator,
  iteration, loop, human-input, tool.
- Ordered response assembler for streaming answers across branches and retries.
- Node catalog: descriptors with JSON Schema config, outputs and handles.
- File resolver contract (data URLs, local directories, policy-checked HTTP).
- Compiles to `wasm32-unknown-unknown`.

**Models and agents (`graphrt-llm`)**
- Providers: OpenAI-compatible (OpenAI, Azure, Groq, DeepSeek, OpenRouter, Mistral,
  Ollama, vLLM...), Anthropic, Google Gemini, AWS Bedrock (SigV4 or API key), and
  TypeSafe System One (Jev) for calibrated classification.
- Nodes: llm (streaming, memory, vision, structured output), question-classifier
  (LLM or Jev engine with confidence thresholds), parameter-extractor, agent
  (tool-calling loop, parallel tools, per-tool human approval), system-one.
- Credential sources for apps: per-request credentials, caching, token broker,
  401/403 refresh-and-retry; providers file with model aliases and defaults.

**Integrations**
- `graphrt-http`: http-request node with an SSRF-safe egress policy (private
  ranges, DNS rebinding, per-hop redirect checks, credential stripping).
- `graphrt-code`: JavaScript code node in QuickJS with memory / time / output
  limits; Python via a remote sandbox or an explicit local subprocess runner.
- `graphrt-mcp`: Model Context Protocol tools over stdio (clean environment) and HTTP.
- `graphrt-doc`: document-extractor for PDF, DOCX, PPTX, XLSX/ODS, EPUB, HTML,
  CSV, e-mail and subtitles, hardened against hostile files.
- `graphrt-rag`: knowledge-retrieval node, embedders, in-memory (optionally
  JSON-file backed), SQLite and Qdrant stores, hybrid vector + BM25 search,
  reranking, chunking, ingestion. The SQLite store keeps a knowledge base in
  one local file with incremental writes, shared safely between processes.

**Extensibility**
- `graphrt-plugin`: plug-and-play plugins over JSON-RPC (process or HTTP), with
  host-granted trust, clean environments, checksums and crash recovery.
- SDKs for plugins in Rust (`graphrt-plugin-sdk`), Python and TypeScript.
- `graphrt-wasm`: sandboxed WebAssembly plugins (wasmi, fuel and memory limits).

**Distribution**
- `graphrt` CLI: `run`, `validate`, `inspect`, `nodes`, `serve` (HTTP + SSE),
  `kb ingest|query`, `plugin list|install|remove|info|new`.
- Distroless container image, release binaries, `install.sh`.
- `graphrt-ffi`: UniFFI bindings for Kotlin (Android) and Swift (iOS), with
  host credential providers and `load_bundle`.
- `graphrt-bundle`: portable `.grt` bundles (workflow, WebAssembly plugins,
  configs) with per-file SHA-256 and optional Ed25519 signatures;
  `graphrt bundle build|inspect|verify|sign|keygen`, `graphrt run app.grt`.
  Building refuses a SQLite store whose write-ahead log still holds commits.

**Operations**
- `graphrt-otel`: OpenTelemetry traces and metrics over OTLP/HTTP (`--otel`,
  standard `OTEL_*` variables, W3C `traceparent` continuation).
- Durable runs for `graphrt serve` (`--store`): resume by run id, async runs,
  event replay, restart-safe paused runs.
- Reproducible benchmarks in `bench/` (docs/benchmarks.md).

### Security
- Three rounds of security review across the engine, nodes, providers,
  credentials, plugins, WebAssembly runtime, document extraction and retrieval,
  with regression tests for every finding.

[Unreleased]: https://github.com/Graphrt/graphrt/compare/v0.11.0...HEAD
[0.11.0]: https://github.com/Graphrt/graphrt/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/Graphrt/graphrt/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/Graphrt/graphrt/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/Graphrt/graphrt/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/Graphrt/graphrt/compare/v0.6.5...v0.7.0
[0.6.5]: https://github.com/Graphrt/graphrt/compare/v0.6.4...v0.6.5
[0.6.4]: https://github.com/Graphrt/graphrt/compare/v0.6.3...v0.6.4
[0.6.3]: https://github.com/Graphrt/graphrt/compare/v0.6.2...v0.6.3
[0.6.2]: https://github.com/Graphrt/graphrt/compare/v0.6.1...v0.6.2
[0.6.1]: https://github.com/Graphrt/graphrt/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/Graphrt/graphrt/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/Graphrt/graphrt/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/Graphrt/graphrt/compare/v0.3.2...v0.4.0
[0.3.2]: https://github.com/Graphrt/graphrt/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/Graphrt/graphrt/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/Graphrt/graphrt/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/Graphrt/graphrt/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/Graphrt/graphrt/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/Graphrt/graphrt/releases/tag/v0.1.0
