# Roadmap and governance

## Direction

**Run your agent everywhere.** graphrt stays a small, embeddable runtime: the
same workflow document runs from a laptop to a container, the edge and a phone.
Models come from API providers; the runtime itself needs no server.

## Done in 0.1

- OpenTelemetry traces and metrics for runs and nodes (`--otel`).
- Portable `.grt` bundles: one signed file holding a workflow, its plugins and configs.
- Run persistence for `graphrt serve` (resume by run id, async runs, restart-safe).
- Reproducible benchmarks (`bench/`, see docs/benchmarks.md).

## Done in 0.2

- Knowledge bases managed at runtime (`/v1/knowledge`): datasets, documents,
  chunking (including parent-child), enable/disable, local SQLite store and
  in-process embeddings.
- Small-device serving: bounded in-memory run store (`--max-runs`) and a trimmed
  server build that runs in 16 MiB of RAM.
- Engine and server roughly 2x / 5-9x faster than 0.1.

## Done in 0.3

- Workflow format v1 frozen, with a published JSON Schema
  ([schema/workflow-v1.schema.json](schema/workflow-v1.schema.json)), `graphrt schema`
  and editor autocomplete.
- Validation reports every error at once with file:line:column, the field path and
  "did you mean" suggestions (`graphrt validate --format json` for tools).
- Webhook triggers for `graphrt serve` (signatures, idempotency, signed completion
  callbacks).
- Opt-in anonymous usage telemetry (off by default) and a self-hostable collector.
- Security review and hardening (JS sandbox limits, secret scrubbing in errors,
  egress policy, serve admission and DNS-rebinding protection); see
  [docs/security.md](docs/security.md).
- Android and iOS sample apps on the Kotlin and Swift bindings
  ([examples/mobile](examples/mobile)).
- Reproducible comparison against LangGraph and LangChain LCEL
  ([bench/compare](bench/compare)).
- Engine, LLM path and server another 20-45% faster, with fewer allocations per node.

## Done in 0.4

- Evaluation: `graphrt eval` with datasets, deterministic, trajectory, retrieval
  and judge assertions (judges are graphrt workflows), trials with pass@k /
  pass^k, baselines, judge calibration and CI gates; a `replay` provider for
  deterministic runs ([docs/evals.md](docs/evals.md)).
- Online evaluation in `graphrt serve` (sampled judges, human feedback, scores
  API) and OpenTelemetry GenAI semantic conventions, with presets for Langfuse,
  LangSmith, Braintrust, Opik, Phoenix and MLflow.
- End-user JWT verification and per-user rate limits for `graphrt serve`.

## Done in 0.5

- `graphrt gateway`: always-on front of scale-to-zero agents, sole
  writer of the run store, re-dispatch after drains, lost replicas and gateway
  restarts, on-prem active/passive HA, warm-up and cost guards
  ([docs/gateway.md](docs/gateway.md)).
- Providers and `graphrt deploy` for local processes, Kubernetes, Cloud Run,
  ECS Fargate, Lambda, Fly and Azure Container Apps (cloud targets tested
  against API fakes; real-cloud verification pending).
- Gateway release build (`graphrt-gateway-<target>`, `:gateway` image) next to
  the slim agent build.

## Done in 0.6

- WebAssembly plugins as agent tools with SSRF-safe outbound HTTP and binary
  bodies, and a warm process pool for process plugins (`--plugin-pool`).
- `graphrt deploy --direct` (preview): one agent online without a gateway on
  Fly.io, Google Cloud Run and AWS Lambda (store in S3), each tested on the
  real cloud ([deploy-direct.md](docs/deploy-direct.md),
  [deploy-cloud-run.md](docs/deploy-cloud-run.md),
  [deploy-direct-aws.md](docs/deploy-direct-aws.md)). The desktop app's
  **Put it online** runs it.
- The gateway's Cloud Run, ECS Fargate and Fly providers checked on real
  clouds ([gateway.md](docs/gateway.md#measured-so-far)).
- Chat page, monitoring page with approvals and push notifications, server
  side conversations, Telegram, WhatsApp, Slack and Microsoft Teams channels,
  an admin console and a chat embed SDK for `graphrt serve`.
- File workspaces for agents (local or S3), images and document tools,
  knowledge connectors (web, REST, Google Drive, Notion, SharePoint).
- Agent memory across runs with a memory graph, subagents, skills and self
  learning (preview), and token and cost budgets per run in every build.
- A real time collaboration server (`graphrt collab`), one browser package
  (`@graphrt-dev/graphrt`) and a mobile SDK (Android AAR, Swift package).
- Bundles read none of the host's env until the host names it (0.6.5).
- Fifteen use cases run end to end in CI, from `examples/` against fake models
  and services, with live variants in the nightly `Live providers` workflow.

## 1.0

1.0 freezes the surfaces people build on. Stable in 1.0, changed only in a
major release after it:

- workflow format v1 ([schema/workflow-v1.schema.json](schema/workflow-v1.schema.json)),
- bundle format v1 (`.grt`),
- plugin manifest v1 (`protocol_version: 1`) and the WebAssembly plugin ABI
  version 1,
- the CLI commands `run`, `serve`, `validate`, `bundle`, `eval`, `nodes`,
  `schema`, `inspect`, `plugin`, `skill`, `learn`, `memory` and `kb`,
- the HTTP API of `graphrt serve` that its OpenAPI file lists (runs, knowledge
  base, workspace files, conversations, devices, approvals, webhooks, memory,
  skills and self learning),
- the gateway with its active/passive HA, its metric names and its providers
  for local processes, Kubernetes, Cloud Run, ECS Fargate, Lambda and Fly,
- direct deploys to Fly, Cloud Run and Lambda,
- the formats on disk and the collaboration server's HTTP API and sync
  protocol,
- the crates `graphrt-core`, `graphrt-llm`, `graphrt-plugin-sdk`,
  `graphrt-bundle` and `graphrt-cli`.

Preview in 1.0, and allowed to change in a minor release (listed in
[CHANGELOG.md](CHANGELOG.md)): the Azure Container Apps provider, channels,
the admin console, the monitoring and chat pages, Web Push, knowledge sources,
the mobile SDK and what else [docs/stability.md](docs/stability.md) lists
under Preview. That page is the contract, this list is a summary of it.
Versions of every piece and how they fit together are in
[docs/compatibility.md](docs/compatibility.md).

1.0.0 is tagged when all of these hold:

- **Green main.** CI, the tests on Linux, macOS and Windows,
  the mobile builds, the size and memory budgets and `cargo deny` pass on
  `main`.
- **A green release.** The release workflow runs end to end on a release
  candidate tag (`v1.0.0-rc.N`): binaries, crates.io, GHCR images, Maven,
  Swift and npm.
- **Live providers.** The nightly `Live providers` workflow has passed with
  the repository secrets set, for every provider in its matrix.
- **Safe by default.** `graphrt serve` refuses to start without an API key on
  an address other than loopback, resume snapshots from clients cannot skip
  approvals or budgets, and workflows read only the env the operator allows.
- **Side effects declared.** Plugin tools can declare their effects in the
  manifest, tools that send or pay ask for approval by default, and the
  official plugins that send messages gate it.
- **Frozen surfaces.** The stable surfaces above are documented as such, the
  HTTP API under `/v1/runs` has a machine readable spec checked against the
  router, the public crates are chosen and checked with
  `cargo-semver-checks`, and the plugin manifest changelog names the release
  of every change.
- **Use cases.** At least ten use cases run end to end in CI (fifteen do).
- **Upgrading.** A guide from 0.x to 1.0 lists every breaking change and how
  to move run stores, snapshots, memory and learning data.
- **Docs.** [SECURITY.md](SECURITY.md) names the supported versions, and the
  compatibility matrix is current.
- **Across repositories.** The desktop app ships signed and notarized macOS
  builds and pins graphrt to the `v1.0.0` tag, and the plugins pass their full
  suite on Windows and macOS.

## Next

- Verification on a real cloud of the gateway's Azure Container Apps provider
  and of Azure Container Apps deploys.
- Managed Kubernetes (GKE, EKS, AKS) on real clusters.
- Mobile builds checked on devices: the device checklist
  ([docs/mobile.md](docs/mobile.md#testing-on-devices)) on an Android phone
  and an iPhone.

## Later

- Workflow versioning and migrations for builder platforms.
- More native providers where OpenAI-compatible endpoints are not enough.
- Signed plugin registry.

## Governance

graphrt is maintained by its original author. Decisions are made in public issues
and pull requests; larger changes start as an issue describing the problem and the
proposed design. Contributors with sustained, high-quality contributions may be
invited as maintainers. See [CONTRIBUTING.md](CONTRIBUTING.md) and
[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).

Versioning follows SemVer. Until 1.0 breaking changes may land in minor
releases. From 1.0 they land only in a major release, except on surfaces marked
preview. Both are listed in [CHANGELOG.md](CHANGELOG.md). Supported versions
are in [SECURITY.md](SECURITY.md).
