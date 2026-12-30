# Stability

From 1.0, Graphrt has two kinds of surface: **stable** and **preview**.

- **Stable** surfaces follow semantic versioning. A minor or patch release
  only adds to them (a new optional field, a new flag, a new route, a new
  accepted value) and never removes, renames or changes the meaning of what
  is there. A breaking change waits for the next major version and is listed
  under **Changed** in the changelog with how to upgrade.
- **Preview** surfaces work and are tested, but **may change in a minor
  release**. A change is listed in the changelog, without a deprecation
  period. Pin the minor version (for example `graphrt 2.2.x`) when you build on one.

Anything not listed as stable below is preview, including every Rust API of a
crate that is not listed under [Rust crates](#rust-crates).

## Stable in 1.0

| Surface | Contract | Reference |
| --- | --- | --- |
| Workflow format, version 1 | Workflow files (YAML or JSON) and their JSON Schema | [workflow-format.md](workflow-format.md), [schema/workflow-v1.schema.json](../schema/workflow-v1.schema.json) |
| Bundle format | `.grt` files with manifest format 1 (and 2 for bundles with `limits`), signatures, what a host gives a bundle | [bundles.md](bundles.md) |
| Plugin manifest, `protocol_version` 1 | `graphrt-plugin.json` / `.yaml` and the plugin JSON-RPC protocol | [plugin-manifest.md](plugin-manifest.md), [plugin-manifest.schema.json](schemas/plugin-manifest.schema.json), [plugins.md](plugins.md) |
| CLI: `graphrt run`, `serve`, `validate`, `bundle` | The commands, their flags, environment variables, exit codes and JSON outputs | [cli.md](cli.md), [bundles.md](bundles.md) |
| HTTP API of `graphrt serve`: runs | `/healthz`, `/readyz`, `GET /v1/workflows`, `POST /v1/workflows/{name}/runs` and `/v1/runs*` (list, get, delete, events, abort, resume, feedback, scores), their bodies, SSE events and status codes | [serving.md](serving.md), [schemas/serve-v1.openapi.json](schemas/serve-v1.openapi.json) |
| HTTP API of `graphrt serve`: knowledge base | `GET`, `POST` `/v1/knowledge/datasets`, `DELETE` of one, `GET /v1/knowledge/resources`, the documents of a dataset (list, add from text, add from a file, get, disable and enable, delete) and `POST /v1/knowledge/retrieve`, with their bodies and status codes. Not the sources (`/v1/knowledge/sources`), see Preview | [serving.md](serving.md#knowledge-base-api), [schemas/serve-v1.openapi.json](schemas/serve-v1.openapi.json) |
| HTTP API of `graphrt serve`: workspace files, conversations, devices, approvals, webhooks | `/v1/files*` (with `--workspace-api`), `/v1/conversations*` (with `--conversations`), `/v1/devices*` (with `--devices`), `/v1/approvals*` (with `--approvals`), `GET /v1/hooks` and `POST /v1/hooks/{hook}` (with `--webhooks`), `GET /v1/nodes` and `POST /v1/validate`, their bodies and status codes. Not Web Push (`/v1/push*`), see Preview | [serving.md](serving.md), [files-and-images.md](files-and-images.md#the-workspace-over-http), [web.md](web.md), [monitoring.md](monitoring.md), [schemas/serve-v1.openapi.json](schemas/serve-v1.openapi.json) |
| HTTP API of `graphrt serve`: memory, skills, self learning | `/v1/memory/{agent}/*` and `/v1/me/memory/*`, `/v1/skills*` and `/v1/learning/{agent}/*`, who may call them (the API key, `403` on an open server) and their bodies and status codes. Routes that ask a model (`drafts/model`, `distill` with `model`, `skill-draft`) are stable in their request and answer, not in what the model writes | [memory.md](memory.md#for-the-owner-v1memory-and-graphrt-memory), [skills.md](skills.md#http-api), [learning.md](learning.md#http-api), [schemas/serve-v1.openapi.json](schemas/serve-v1.openapi.json) |
| CLI: `eval`, `nodes`, `schema`, `inspect`, `plugin` (`list`, `install`, `search`, `remove`, `info`, `run`, `check`, `new`), `skill`, `learn`, `memory`, `kb` | The commands, their flags, environment variables, exit codes and JSON outputs. `cli_docs` checks that every flag of these commands is in the reference | [cli.md](cli.md), [evals.md](evals.md), [skills.md](skills.md), [learning.md](learning.md), [memory.md](memory.md) |
| Gateway: client API | `POST /v1/deployments/{d}/runs` (blocking, `stream`, `async`), `GET` of a run and its events, `resume`, `abort`, `feedback`, webhook ingress, `warm`, their bodies, SSE events, status codes and error types (for example `401`, `429` with `Retry-After`, `410 version_retired`) | [gateway.md](gateway.md) |
| Gateway: configuration and deploy | The documented keys of `gateway.yaml` (`listen`, `store`, `deployments`, `pool`, `quotas`, `warm`, `crons`, `hooks`, `providers`), `graphrt gateway` and `graphrt deploy --target local\|k8s\|cloud-run\|ecs\|lambda\|fly` with their flags, exit codes and provider settings (`--set`), and the immutable versions with their 7 days of retention | [gateway.md](gateway.md), [cli.md](cli.md) |
| Gateway: agent protocol, `Graphrt-Protocol: 1` | The signed `/internal/v1` API between the gateway and `graphrt serve --trust-gateway`, epochs, drain and re-dispatch | [gateway-protocol.md](gateway-protocol.md) |
| Gateway: active/passive (HA) | `ha:` of `gateway.yaml` (`node_id`, `lease_dir`, `takeover`, `heartbeat_ms`, `stale_after_ms`, `poll_ms`, `kill_stale_holder`, `verify_store`, `shutdown_grace_ms`), `graphrt gateway --ha-node`, `graphrt gateway ha status` and `ha promote`, their JSON, and what a failover does (one active, the old one can never write again, runs are re-dispatched, cron and webhook run ids stay unique). The files in the lease directory and the audit lines are not part of it | [gateway-ha.md](gateway-ha.md) |
| Gateway: Prometheus metrics | The names, types and label names of `GET /metrics`, listed in a file that a test compares with the rendered text. A release only adds metrics. Values and help texts are not part of it | [gateway.md](gateway.md#metrics), [schemas/gateway-metrics.txt](schemas/gateway-metrics.txt) |
| Direct deploys: Fly, Cloud Run, Lambda | `graphrt deploy --direct` with `--target fly\|cloud-run\|lambda`: `deploy`, `status`, `list-versions`, `rollback`, `pause`, `resume`, `remove` (and the API key commands of Lambda), their flags, exit codes, and the JSON Lines (`step`, `result`, `error`, `api_key`) with their error codes, checked against the JSON Schemas. Not included, still preview: `--schedule`, `--channel`, `--push`, Python plugins, bundles that carry a knowledge store of many MB | [deploy-direct.md](deploy-direct.md), [deploy-cloud-run.md](deploy-cloud-run.md), [deploy-direct-aws.md](deploy-direct-aws.md), [schemas](schemas/deploy-direct.schema.json) |
| Gateway providers: local processes, Kubernetes, Cloud Run, ECS Fargate, Lambda, Fly Machines | What each provider page documents: its entry under `providers:`, its deploy settings, its credentials and IAM roles, and how it wakes, releases, drains and retires versions. Measured latencies on those pages are measurements and targets, not guarantees | [kubernetes-provider.md](kubernetes-provider.md), [gateway-cloud-run.md](gateway-cloud-run.md), [gateway-aws.md](gateway-aws.md), [gateway-fly.md](gateway-fly.md) |
| Formats on disk: run store (directory), gateway store, paused run snapshots, memory, lessons, skills | The format version of each store, that every 1.x build reads what an older build wrote (back to 0.6.5), and that a store of a newer format is refused and left untouched. Tested with stores written by the released 0.6.5, 0.12.1 and 0.18.0 binaries | [disk-formats.md](disk-formats.md), [upgrading.md](upgrading.md) |
| Collaboration server: HTTP API and sync protocol | The routes of [collab-v1.openapi.json](schemas/collab-v1.openapi.json) (sign in tokens, invites, workspaces, members, projects, versions, audit log, secrets and the sync WebSocket `graphrt-collab.v1`), their bodies, status codes and the JSON error. Each release is smoke tested on the live server at collab.graphrt.com, and the router is compared with the spec by `crates/graphrt-collab/tests/openapi.rs` | [collab.md](collab.md#api), [schemas/collab-v1.openapi.json](schemas/collab-v1.openapi.json) |
| Collaboration server: data directory | `data_dir/format` (1). Every 1.x server opens what the 0.18 server wrote (tested with a directory of the 0.18.0 image), and refuses a newer format and leaves it untouched | [disk-formats.md](disk-formats.md) |
| WebAssembly plugin ABI, version 1 | The exports and imports of a module, the JSON of the manifest, requests and responses, and the limits. A module built for ABI 1 by any release since the SDK began still loads and runs | [wasm-plugins.md](wasm-plugins.md#abi-version-1) |
| Rust crates `graphrt-core`, `graphrt-llm`, `graphrt-plugin-sdk`, `graphrt-bundle`, `graphrt-cli` (binary) | Public items of these crates, checked by `cargo semver-checks` before each release | [Rust crates](#rust-crates) |

The OpenAPI file covers exactly the stable HTTP routes. Every error of those routes is the JSON envelope `{error, type, status}` ([serving.md](serving.md#errors)), also the `400`, `415`, `422`, `404` and `405` that the parser and the router answer; `serve_error_envelope` has a test per status code. A new `type` may appear in a minor release, `status` is the contract. A test compares it with the
router of `graphrt serve` (`crates/graphrt-cli/tests/serve_openapi.rs`), and another
calls every operation of the routes beyond the runs API and checks each status and
body against the spec (`serve_stable_routes.rs`).

## Preview in 1.0

These may change in a minor release:

| Surface | Reference |
| --- | --- |
| Azure Container Apps provider of the gateway (`kind: aca`, `--target aca`): not yet run on a real Azure account, so it stays preview until it is | [deploy-azure.md](deploy-azure.md) |
| Direct deploys with `--schedule`, `--channel`, `--push`, Python plugins, large bundles with knowledge | [deploy-direct.md](deploy-direct.md), [deploy-direct-aws.md](deploy-direct-aws.md) |
| Channels (`/v1/channels*`, Telegram, WhatsApp, Slack, Teams): no real account of any provider was used to test them, the tests use fake providers | [channels.md](channels.md), [slack-teams.md](slack-teams.md) |
| The admin console (`--console`, `/console`): the sign in with OpenID Connect was not tried against a real identity provider, and three tests are all that locks its routes | [console.md](console.md) |
| The monitoring page, the chat page and widget and their config (`/monitor*`, `/chat*`, `/v1/monitor/config`, `/v1/chat/*`): pages and a widget, not a contract of data | [monitoring.md](monitoring.md), [web.md](web.md) |
| Web Push (`/v1/push*`): needs a browser push service | [monitoring.md](monitoring.md) |
| Knowledge sources (`/v1/knowledge/sources`, `graphrt kb sync`): web, API, Google Drive, Notion and SharePoint were not tried against real accounts | [knowledge-connectors.md](knowledge-connectors.md) |
| CLI commands not listed as stable: `estimate`, `savings` (they need a `graphrt-router`), `heal`, `trace`, `recording`, `telemetry`, `plugin approve`, `plugin prepare`, `plugin publish`, `collab` | [cli.md](cli.md) |
| The collaboration server: the invite page and sign in with an identity provider (`/join`, `/v1/auth/login`, `/v1/auth/callback`: no real identity provider was tried by the tests), the plugin services (`/v1/workspaces/{ws}/services*`), and the `graphrt collab` command with `collab.yaml` (the command is not in the release binaries, and the config has no test that locks its keys) | [collab.md](collab.md) |
| The mobile SDK (Android AAR, Swift package) | [mobile.md](mobile.md) |
| The Rust guest SDK for WebAssembly plugins (`sdk/wasm/rust/graphrt-wasm-guest`): it is on crates.io with its own version number (0.1.0 went out with graphrt 1.0.0-rc.0), and the release workflow publishes a new version when there is one. While that number is 0.x its Rust API may change in a minor release of the SDK. The ABI it speaks (version 1) is stable | [wasm-plugins.md](wasm-plugins.md#writing-a-plugin-in-rust) |
| On disk formats not listed as stable: run store on S3 and the knowledge base (SQLite vector store) | [disk-formats.md](disk-formats.md#stores-that-are-not-covered-yet) |

## Rust crates

Graphrt publishes all its crates to crates.io, because `graphrt-cli` depends
on them. Five are the public Rust surface of 1.0:

| Crate | What it is for |
| --- | --- |
| `graphrt-core` | The engine: graphs, nodes, the variable pool, events, snapshots, the tool contract |
| `graphrt-llm` | Model providers and the LLM nodes (`llm`, `agent`, ...) |
| `graphrt-plugin-sdk` | Writing a plugin in Rust |
| `graphrt-bundle` | Reading, checking and signing bundles |
| `graphrt-cli` | The `graphrt` binary (its library API is internal) |

Every other crate says **Internal** at the top of its README: it exists for
these five, and its API may change in any release. Depend on one only with an
exact version (`=1.2.3`). `scripts/check-crate-readmes.py` checks the banner of
every crate in CI.

Why each group stays Internal, and where its stable contract is instead:

| Crates | Why Internal | Stable contract |
| --- | --- | --- |
| `graphrt-util` | Small helpers shared by the other crates | None, it is not a product surface |
| `graphrt-http`, `graphrt-code`, `graphrt-mcp`, `graphrt-doc`, `graphrt-docgen`, `graphrt-files`, `graphrt-image`, `graphrt-rag`, `graphrt-connect`, `graphrt-heal`, `graphrt-record`, `graphrt-eval`, `graphrt-ui`, `graphrt-otel`, `graphrt-channel`, `graphrt-gcp` | The implementations behind node kinds, tools and commands. They register into `graphrt-core` and nobody needs them without the CLI or the engine | The node kinds in the [workflow format](workflow-format.md) and the CLI commands |
| `graphrt-plugin`, `graphrt-plugin-scan`, `graphrt-wasm` | The host side of plugins. `graphrt-plugin-scan` is also run by the marketplace and the CI of the plugins repository, which pin an exact version | The [plugin manifest](plugin-manifest.md), the plugin protocol and the [WebAssembly ABI](wasm-plugins.md#abi-version-1) |
| `graphrt-memory`, `graphrt-learn`, `graphrt-skill` | The stores of memory, lessons and skills. Their API follows the agent nodes | The [formats on disk](disk-formats.md) and the CLI |
| `graphrt-gateway`, `graphrt-provider-api`, `graphrt-provider-aws`, `graphrt-provider-azure`, `graphrt-provider-fly`, `graphrt-provider-k8s` | The gateway and its cloud providers. They exist for `graphrt gateway` and `graphrt deploy` | `gateway.yaml`, the gateway HTTP API and the agent protocol |
| `graphrt-collab`, `graphrt-console` | The servers behind `graphrt collab` and the admin console | The [collaboration server's HTTP API](schemas/collab-v1.openapi.json). The console is preview |
| `graphrt-ffi` | The Rust side of the mobile SDK. People use the generated Kotlin and Swift API, not this crate | The mobile SDK. The release workflow runs `cargo semver-checks` on this crate too, because its public items are what the bindings export |

## How a release checks it

- `cargo semver-checks` runs on the public crates (and on `graphrt-ffi`, for the
  mobile SDK) in the release workflow, against the last version on crates.io, before anything is
  published.
- `schema/workflow-v1.schema.json` and `docs/schemas/plugin-manifest.schema.json`
  are checked against the parsers (`schema` and `manifest_schema` tests).
- `docs/schemas/serve-v1.openapi.json` is checked against the router
  (`serve_openapi` test) and against real answers (`serve_stable_routes` test).
- `docs/cli.md` is checked against `--help` of the stable commands (`cli_docs` test).
- `docs/schemas/gateway-metrics.txt` is checked against what `GET /metrics`
  renders, and against `docs/gateway.md` (`metrics_contract` test).
- The JSON Lines of direct deploys are checked against
  `docs/schemas/deploy-direct*.schema.json` (`deploy_direct*` tests).
- The failover of active/passive gateways runs as real processes
  (`gateway_failover` test) and as a simulation of 1,000 seeds on every pull
  request (`failover_simulation` test).
