# Stability

From 1.0, Graphrt has two kinds of surface: **stable** and **preview**.

- **Stable** surfaces follow semantic versioning. A minor or patch release
  only adds to them (a new optional field, a new flag, a new route, a new
  accepted value) and never removes, renames or changes the meaning of what
  is there. A breaking change waits for the next major version and is listed
  under **Changed** in the changelog with how to upgrade.
- **Preview** surfaces work and are tested, but **may change in a minor
  release**. A change is listed in the changelog, without a deprecation
  period. Pin the minor version (`graphrt 1.2.x`) when you build on one.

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
| Gateway: client API | `POST /v1/deployments/{d}/runs` (blocking, `stream`, `async`), `GET` of a run and its events, `resume`, `abort`, `feedback`, webhook ingress, `warm`, their bodies, SSE events, status codes and error types (for example `401`, `429` with `Retry-After`, `410 version_retired`) | [gateway.md](gateway.md) |
| Gateway: configuration and deploy | The documented keys of `gateway.yaml` (`listen`, `store`, `deployments`, `pool`, `quotas`, `warm`, `crons`, `hooks`, `providers`), `graphrt gateway` and `graphrt deploy --target local\|k8s\|cloud-run\|ecs\|lambda\|fly` with their flags, exit codes and provider settings (`--set`), and the immutable versions with their 7 days of retention | [gateway.md](gateway.md), [cli.md](cli.md) |
| Gateway: agent protocol, `Graphrt-Protocol: 1` | The signed `/internal/v1` API between the gateway and `graphrt serve --trust-gateway`, epochs, drain and re-dispatch | [gateway-protocol.md](gateway-protocol.md) |
| Gateway providers: local processes, Kubernetes, Cloud Run, ECS Fargate, Lambda, Fly Machines | What each provider page documents: its entry under `providers:`, its deploy settings, its credentials and IAM roles, and how it wakes, releases, drains and retires versions. Measured latencies on those pages are measurements and targets, not guarantees | [kubernetes-provider.md](kubernetes-provider.md), [gateway-cloud-run.md](gateway-cloud-run.md), [gateway-aws.md](gateway-aws.md), [gateway-fly.md](gateway-fly.md) |
| Rust crates `graphrt-core`, `graphrt-llm`, `graphrt-plugin-sdk`, `graphrt-bundle`, `graphrt-cli` (binary) | Public items of these crates, checked by `cargo semver-checks` before each release | [Rust crates](#rust-crates) |

The OpenAPI file covers exactly the stable HTTP routes, and a test compares
it with the router of `graphrt serve` (`crates/graphrt-cli/tests/serve_openapi.rs`).

## Preview in 1.0

These may change in a minor release:

| Surface | Reference |
| --- | --- |
| Gateway active/passive (HA) | [gateway-ha.md](gateway-ha.md) |
| Azure Container Apps provider of the gateway (`kind: aca`, `--target aca`): not yet run on a real Azure account | [deploy-azure.md](deploy-azure.md) |
| Direct deploys (`graphrt deploy --direct`) and their JSON Lines | [deploy-direct.md](deploy-direct.md), [deploy-cloud-run.md](deploy-cloud-run.md), [deploy-direct-aws.md](deploy-direct-aws.md) |
| Skills (`graphrt skill`, `/v1/skills`) | [skills.md](skills.md) |
| Self learning (`graphrt learn`, `/v1/learning`) | [learning.md](learning.md) |
| Every other HTTP route of `graphrt serve` (knowledge, files, chat, conversations, channels, devices, approvals, monitor, console, memory, webhooks) | [serving.md](serving.md), [web.md](web.md), [monitoring.md](monitoring.md) |
| Every other CLI command (`eval`, `plugin`, `nodes`, `schema`, `gateway ha`, `deploy --direct`, `collab`, ...) | [cli.md](cli.md) |
| The collaboration server, the mobile and WebAssembly SDKs | [collab.md](collab.md), [mobile.md](mobile.md) |
| On disk formats of the run store, gateway store, memory, skill and lesson stores | read them through the CLI or the APIs |
| The Prometheus metric names of the gateway | [gateway.md](gateway.md) |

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
exact version (`=1.2.3`).

## How a release checks it

- `cargo semver-checks` runs on the five public crates in the release
  workflow, against the last version on crates.io, before anything is
  published.
- `schema/workflow-v1.schema.json` and `docs/schemas/plugin-manifest.schema.json`
  are checked against the parsers (`schema` and `manifest_schema` tests).
- `docs/schemas/serve-v1.openapi.json` is checked against the router
  (`serve_openapi` test).
