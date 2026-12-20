---
name: graphrt
description: Entry point for building with Graphrt, the runtime for agentic AI workflows written as YAML graphs. Use when a project has graphrt.yaml or workflow YAML files with graph.nodes, when the user mentions Graphrt or the graphrt CLI, or before writing a workflow, plugin or agent for it. Says which graphrt skill to load next and how to check work against the real binary.
license: Apache-2.0
metadata:
  version: "1.0.0"
---

# Building with Graphrt

Graphrt runs workflows: YAML (or JSON) documents with a graph of nodes and
edges, run by the `graphrt` binary on a laptop, a server or a phone. A node
calls a model, an agent loop, an HTTP API, a plugin or plain logic.

## Pick the next skill

| Task | Skill |
| --- | --- |
| Write or change a workflow (nodes, inputs, outputs, branches, loops, `graphrt run`) | `graphrt-workflows` |
| Add node kinds or tools in Python, TypeScript, Rust or WebAssembly, publish them | `graphrt-plugins` |
| Build an agent: model, tools, runtime skills, knowledge from PDFs, memory, providers | `graphrt-agents` |
| A validation error, a failed run, a plugin that does not load, tests and evals | `graphrt-debugging` |

Load only what the task needs. Each skill points at its own reference files.

## The binary is the source of truth

Never guess a node kind, a config field or a flag. Ask the installed binary:

```sh
graphrt version                  # version and the cargo features of this build
graphrt nodes                    # every node kind, plugins included
graphrt nodes --kind llm         # outputs, branch handles and config fields of one kind
graphrt nodes --kind llm --json  # full descriptor with the config JSON Schema
graphrt schema > workflow.schema.json   # JSON Schema of workflow documents for this build
graphrt validate app.yaml --format json # every problem at once, with line and column
```

A field that is not in `graphrt nodes --kind <kind>` does not exist in this
build. Some kinds and fields depend on cargo features (`graphrt version` lists
them): the release binaries have everything this skill set uses.

If `graphrt` is not installed:

```sh
curl -fsSL https://raw.githubusercontent.com/Graphrt/graphrt/main/install.sh | sh
```

or `brew install graphrt/graphrt/graphrt`.

## The loop

1. Write the workflow (or plugin, or agent).
2. `graphrt validate <file>` until it reports no errors.
3. Run it: `graphrt run <file> --input key=value`. Prefer an offline run first
   (no model) or a `replay` provider, see `graphrt-debugging`.
4. Lock the behaviour in with `graphrt eval` test cases.

Stop and ask the user before you pick a model provider, spend money on model
calls, or give an agent a tool that sends messages, pays or deletes.

## Project layout

```text
graphrt.yaml          project config: plugins, env file, providers, budgets
workflows/            one workflow per file, the file name is its name
prompts/              Markdown prompt files a workflow reads
plugins/              local plugins
evals/                *.eval.yaml test suites
.env                  model keys, chmod 600, never committed
```

`graphrt run`, `validate`, `inspect` and `serve` read the nearest
`graphrt.yaml` above the workflow. See `graphrt-workflows` for its keys.

## Two kinds of skills

This skill set is for coding agents that write Graphrt projects. Graphrt also
has **runtime skills**: `SKILL.md` packages an `agent` node loads while it runs
(`skills: [refund-policy]`, managed with `graphrt skill`). Those are covered in
`graphrt-agents`. Do not install these coding skills with `graphrt skill`.

## Docs

The full guides live in the Graphrt repository, under `docs/`:
<https://github.com/Graphrt/graphrt/tree/main/docs>. Start with
`workflow-format.md`, `cli.md`, `plugins.md` and `providers.md`.

`assets/agents-template.md` is a short template for a project's own `AGENTS.md` or
`CLAUDE.md`. Copy it into the project root when the user wants one.
