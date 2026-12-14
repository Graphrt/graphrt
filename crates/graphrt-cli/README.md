# graphrt-cli

> **Stable from 1.0:** the `graphrt` binary's `run`, `serve`, `validate`
> and `bundle` commands and the runs API of `serve`. The library API of
> this crate is internal. See
> [docs/stability.md](https://github.com/Graphrt/graphrt/blob/main/docs/stability.md).

The Graphrt command line runner and HTTP server for agentic workflow graphs.

Part of [Graphrt](https://github.com/Graphrt/graphrt) — **run your agent everywhere**: one small runtime for
agentic AI workflows on servers, containers, the edge and phones.

```sh
cargo install graphrt-cli   # installs the `graphrt` binary
```

- Documentation: <https://docs.rs/graphrt-cli>
- Guide: [Command-line reference](https://github.com/Graphrt/graphrt/blob/main/docs/cli.md)
- Project README: <https://github.com/Graphrt/graphrt#readme>

## Cargo features

`graphrt-cli` has many features, one per optional part of the binary. Two of
them are groups, a name for a list of the others:

| Group | Members | Use |
| --- | --- | --- |
| `default` | everything a developer wants on a laptop: the nodes, `serve` with its pages and channels, plugins, knowledge bases, the deploy commands | `cargo install graphrt-cli` |
| `slim` | `serve`, `llm`, `plugins` | the smallest agent, the base of the size budgets in `bench/budgets.toml` and of the chatbot image |
| `full` | `default` plus `eval`, `online-eval`, `skills`, `learning`, `console`, `record`, `heal` | what the release binaries and the GHCR image ship |

A group adds nothing of its own, so `--features slim` and
`--features serve,llm,plugins` build the same binary. Build a small one from
`slim` and add what it needs:

```sh
cargo build -p graphrt-cli --no-default-features --features slim            # a small agent
cargo build -p graphrt-cli --no-default-features --features slim,jwt,wasm   # with end user JWTs and WebAssembly plugins
cargo build -p graphrt-cli --features full                                   # the release build
cargo build -p graphrt-cli --features full,gateway-all                       # the gateway release build
```

The other features group by what they switch on:

- Nodes and tools: `llm`, `http`, `code`, `python`, `doc`, `mcp`, `rag`,
  `connectors`, `local-embed`, `files`, `image`, `documents`, `text-check`, `delay`,
  `assert`, `rule-check`, `fact-set`, `compare-numbers`, `pii-guard`, `provenance`,
  `grounding-attribution`, `context`, `memory`, `memory-graph`, `subagents`,
  `parallel-budget`.
- Plugins: `plugins`, `wasm`, `bundle`, `mcp-presets`, `plugin-env`,
  `plugin-sandbox`, `plugin-yank`, `plugin-check`, `plugin-run`,
  `plugin-publish`.
- The server: `serve`, `trust-gateway`, `jwt`, `cors`, `run-follow`,
  `conversations`, `web-chat`, `devices`, `approvals`, `web-push`,
  `web-monitor`, `named-api-keys`, `scores`, `langfuse`, `console`, `collab`, and the channels
  `channel-telegram`, `channel-whatsapp`, `channel-slack`, `channel-teams`.
- Evaluation, recording and learning: `eval`, `online-eval`, `replay`,
  `record`, `cost`, `heal`, `skills`, `learning`.
- Deployment: `gateway` and its providers (`gateway-k8s`, `gateway-cloud-run`,
  `gateway-ecs`, `gateway-lambda`, `gateway-fly`, `gateway-aca`,
  `gateway-all`), `deploy-fly`, `deploy-cloud-run`, `deploy-aws`, `store-s3`,
  `files-s3`.
- Other: `project`, `otel`, `telemetry`, `mimalloc`, `image-heic`.

Features keep their names between releases, because other projects ask for them
by name (Graphrt Desktop and Graphrt Studio build `graphrt-cli` with
`web-push`, `approvals` and `plugin-env`). Each one has a comment in
[`Cargo.toml`](Cargo.toml) with what it adds and what builds it is left out of.
Features that only forward to a feature of another crate (`text-check`, `delay`,
`assert`, `rule-check`, `fact-set`, `compare-numbers`, `grounding-attribution`,
`mcp-presets` and the `gateway-*` providers) have no `cfg` of their own in
this crate.

Licensed under the Apache License, Version 2.0.
