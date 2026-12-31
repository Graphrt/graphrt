# Graphrt

[![CI](https://github.com/Graphrt/graphrt/actions/workflows/ci.yml/badge.svg)](https://github.com/Graphrt/graphrt/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/graphrt-cli.svg?color=2DD4BF)](https://crates.io/crates/graphrt-cli)
[![npm](https://img.shields.io/npm/v/@graphrt-dev/graphrt.svg?color=2DD4BF)](https://www.npmjs.com/package/@graphrt-dev/graphrt)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-2DD4BF.svg)](LICENSE)

**Run your agent everywhere.**

Graphrt is a small Rust runtime that runs agentic AI workflows, described in
one YAML or JSON file, from a single binary, an HTTP server, a phone app or
your own Rust program.

A workflow is a graph of nodes: LLM calls, tool calling agents, MCP tools,
knowledge retrieval, document extraction, HTTP requests, sandboxed code,
branches, loops and human approvals. The runtime itself needs no server: the
same file runs on a laptop, in a container, on a small device or inside an
Android or iOS app. Models come from API providers.

Website: [graphrt.com](https://graphrt.com). Contact: [hello@graphrt.com](mailto:hello@graphrt.com).

## Install

```sh
# Linux and macOS: prebuilt static binary, checked against the release's SHA256SUMS
curl -fsSL https://raw.githubusercontent.com/Graphrt/graphrt/main/install.sh | sh

# The gateway build: the same CLI plus `graphrt gateway` and `graphrt deploy`
curl -fsSL https://raw.githubusercontent.com/Graphrt/graphrt/main/install.sh | sh -s -- --gateway

# Homebrew (macOS and Linux, arm64 and x86_64), the agent build
brew install graphrt/graphrt/graphrt

# Container (linux/amd64, linux/arm64), serves the workflows in ./flows
docker run --rm -p 8080:8080 -v "$PWD/flows:/workflows:ro" -e GRAPHRT_API_KEY=change-me ghcr.io/graphrt/graphrt

# From source with Rust 1.94+ (1.89+ without the `local-embed` feature)
cargo install graphrt-cli
```

Archives for Linux (x86_64, aarch64, static musl), macOS (x86_64, aarch64) and
Windows (x86_64) are on the [releases page](https://github.com/Graphrt/graphrt/releases),
together with the Android AAR and the Swift XCFramework. Each platform has two
builds: `graphrt-<target>` (run, serve, eval) and `graphrt-gateway-<target>`
(adds the gateway and `graphrt deploy`). The container image has the same two
flavors: `ghcr.io/graphrt/graphrt` and `ghcr.io/graphrt/graphrt:gateway`.

The Homebrew tap [Graphrt/homebrew-graphrt](https://github.com/Graphrt/homebrew-graphrt)
gets the formula of each release when the release is published, and installs
the same agent archive as `install.sh`.

Optional features for `cargo install`: `eval,online-eval` (`graphrt eval`,
`serve --evaluators`), `skills,learning` (`graphrt skill`, `graphrt learn`),
`gateway-all` (`graphrt gateway`, `graphrt deploy`). The release binaries
already include eval, skills and learning. `graphrt collab` (the collaboration
server) is in neither release build, only in the `:<version>-collab` image and
in `cargo install graphrt-cli --features collab`, see
[docs/collab.md](docs/collab.md#quick-start-local).

## Quick start

The examples live in this repository:

```sh
git clone https://github.com/Graphrt/graphrt && cd graphrt

graphrt run examples/hello.yaml --input name=Ada
# {"greeting": "Hello, Ada."}

graphrt run examples/branching.yaml --input priority:=9 --input subject="DB down"
# URGENT: paging on-call for 'DB down' (priority 9)

OPENAI_API_KEY=sk-... graphrt run examples/chatbot.yaml --sys query="What is a DAG?"
# tokens stream to your terminal
```

Pause for a human and resume later:

```sh
graphrt run examples/approval.yaml --input amount:=1200 --input reason="New laptop"
# exit code 3: paused, snapshot written to examples/approval.snapshot.json

graphrt run examples/approval.yaml --resume examples/approval.snapshot.json \
  --resume-input 'review={"action":"approve","values":{"note":"ok"}}'
# Approved 1200 (ok)
```

Serve every workflow in a folder over HTTP, with Server Sent Events:

```sh
GRAPHRT_API_KEY=change-me graphrt serve examples/ --addr 127.0.0.1:8080

curl -N -H 'Authorization: Bearer change-me' -H 'Content-Type: application/json' \
  -d '{"inputs":{"name":"Ada"},"stream":true}' \
  http://localhost:8080/v1/workflows/hello/runs
```

Building with a coding agent? Install the Graphrt skills for it, so it writes
workflows, plugins and agents that validate
([docs/agent-skills.md](docs/agent-skills.md)):

```sh
curl -fsSL https://raw.githubusercontent.com/Graphrt/graphrt/main/skills/install.sh | sh
```

Or as a plugin: `claude plugin marketplace add Graphrt/graphrt`, or `codex plugin marketplace add Graphrt/graphrt`
(see [Install as a plugin](docs/agent-skills.md#install-as-a-plugin-claude-code-and-codex)).

## A workflow

```yaml
version: "1"
name: support-triage
env:
  - { name: CRM_TOKEN, type: secret }
graph:
  nodes:
    - id: start
      type: start
      variables: [{ variable: ticket, type: paragraph, required: true }]

    - id: classify
      type: question-classifier
      model: { provider: openai, name: gpt-5.4-mini }
      query_variable_selector: [start, ticket]
      classes: [{ id: billing, name: Billing }, { id: bug, name: Bug report }]

    - id: lookup
      type: http-request
      method: get
      url: "https://crm.example.com/api/tickets?q={{#start.ticket#}}"
      authorization: { type: api-key, config: { type: bearer, api_key: "{{#env.CRM_TOKEN#}}" } }
      retry: { max_retries: 3, interval_ms: 500, backoff: 2.0 }
      timeout_ms: 10000
      on_error: { strategy: fail-branch }

    - id: reply
      type: answer
      answer: "Category: {{#classify.class_name#}}"
  edges:
    - { source: start, target: classify }
    - { source: classify, target: lookup, handle: billing }
    - { source: classify, target: reply, handle: bug }
    - { source: lookup, target: reply }
```

Values are referenced as `{{#node.output.path#}}`. `graphrt validate` checks a
file, `graphrt nodes` lists every node kind in your build, and `graphrt schema`
prints a JSON Schema for editors. The format is in
[docs/workflow-format.md](docs/workflow-format.md).

## Features

- **Nodes**: start, end and answer, if/else, templates, loops and iterations
  (per item errors and a `max_failed_ratio` limit), human input, `llm`,
  `agent` (tool calling loop with parallel calls and approvals), classifier,
  parameter extractor, HTTP request (binary downloads kept in the workspace
  and passed on by reference), code (JavaScript in QuickJS, Python; inline
  or from a `.js`/`.py` file), document extractor, knowledge retrieval, text
  checks.
  See [docs/workflow-format.md](docs/workflow-format.md).
- **Models**: any OpenAI compatible API (OpenAI, Azure OpenAI, Ollama, vLLM
  and others), Anthropic, Google Gemini, AWS Bedrock and TypeSafe. OpenAI,
  Anthropic and Gemini get a JSON Schema in their own structured output mode
  where the model has one, and OpenAI and Anthropic take an `effort`
  parameter. See
  [docs/providers.md](docs/providers.md) and, for keys on user devices,
  [docs/credentials.md](docs/credentials.md).
- **Files and images**: a sandboxed file workspace for agents, and vision
  input that is checked, stripped of metadata and resized before a model sees
  it (HEIC photos in builds with `image-heic`). Attach local files to a run
  with `graphrt run --file photo.jpg`. See
  [docs/files-and-images.md](docs/files-and-images.md).
- **Budgets**: a token and a cost limit per run (`--max-cost-per-run`),
  checked before every model call. Parallel calls hold what they may cost, so
  a run passes its limit by at most one call, and the items an iteration
  finished are kept when the budget runs out (not in the slim builds). See
  [docs/workflow-format.md](docs/workflow-format.md).
- **Durable runs**: a run can pause anywhere (human input, tool approval) as a
  JSON snapshot and resume later, also inside loops.
- **Serving**: `graphrt serve` streams runs over SSE, reconnects with
  `Last-Event-ID`, verifies per user JWTs, drains on SIGTERM and has a chat
  page, monitoring, webhooks and channels (Slack, Teams, Telegram, WhatsApp).
  See [docs/serving.md](docs/serving.md).
- **Knowledge bases**: in memory, SQLite or Qdrant stores, embeddings on the
  CPU or from an API, vector, keyword and hybrid search, connectors for web
  sites, REST APIs, Google Drive, Notion and SharePoint. See
  [docs/serving.md](docs/serving.md#knowledge-base-api) and
  [docs/knowledge-connectors.md](docs/knowledge-connectors.md).
- **Evaluation**: `graphrt eval` runs test cases with assertions, agent
  trajectories and LLM judges, and gates CI on the pass rate. See
  [docs/evals.md](docs/evals.md).
- **Plugins**: add node kinds and agent tools in Python, TypeScript, Rust or
  WebAssembly without rebuilding Graphrt (`graphrt plugin new`). See
  [docs/plugins.md](docs/plugins.md).
- **Deploy**: a container, `graphrt deploy --direct` to Fly.io, Cloud Run or
  AWS Lambda, or the gateway that wakes agents on demand on
  Kubernetes, Cloud Run, ECS, Lambda, Fly (stable) or Azure Container Apps
  (preview). See
  [docs/deploy.md](docs/deploy.md) and [docs/gateway.md](docs/gateway.md).
- **Everywhere else**: Kotlin and Swift bindings for Android and iOS
  ([docs/mobile.md](docs/mobile.md)), the npm package `@graphrt-dev/graphrt`
  for browsers ([docs/web.md](docs/web.md)), and `graphrt-core` as a Rust
  library ([docs/embedding.md](docs/embedding.md)).
- **Safe defaults**: secrets are masked in events, logs and snapshots, HTTP
  egress blocks private networks, code runs with memory and time limits and no
  I/O. See [docs/security.md](docs/security.md).
- **Small**: no Python, Node or database needed at runtime. Sizes and
  measurements are in [docs/benchmarks.md](docs/benchmarks.md).

## Telemetry

The `graphrt` binary has anonymous usage telemetry that is off by default.
Nothing is sent unless you run `graphrt telemetry enable` (or set
`GRAPHRT_TELEMETRY=1`), and never when `DO_NOT_TRACK` is set or in CI.
`graphrt telemetry status` prints exactly what would be sent. The libraries and
mobile bindings contain no telemetry. Details in [docs/telemetry.md](docs/telemetry.md).

## Documentation

- [Docs index](docs/README.md)
- [CLI reference](docs/cli.md)
- [Architecture](docs/architecture.md)
- [Stability](docs/stability.md): what follows semantic versioning from 1.0
  and what is preview
- [Changelog](CHANGELOG.md) and [Roadmap](ROADMAP.md)

## Contributing

Issues and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md)
and the [Code of Conduct](CODE_OF_CONDUCT.md). Report vulnerabilities
privately as described in [SECURITY.md](SECURITY.md).

## License

Apache-2.0. See [LICENSE](LICENSE).
