---
name: graphrt-plugins
description: Builds Graphrt plugins that add node kinds and agent tools in Python, TypeScript, Rust or WebAssembly, with the graphrt-plugin.json manifest, min_graphrt_version, tool effects, tests and release to the graphrt-plugins catalog. Use when a workflow needs logic or an API no built-in node covers, or when creating, testing, versioning or publishing a plugin.
license: Apache-2.0
metadata:
  version: "1.0.0"
---

# Graphrt plugins

A plugin is a folder with a `graphrt-plugin.json` manifest and code. Its node
kinds are named `<plugin>.<kind>` and its tools are offered to `tool` and
`agent` nodes under provider `<plugin>`. No graphrt rebuild is needed.

Check first that no built-in node or catalog plugin already does the job:
`graphrt nodes` and `graphrt plugin search <word>`.

## Pick a runtime

| Runtime | When |
| --- | --- |
| `process`, Python | Most plugins. Libraries from PyPI, a pinned Python provisioned by graphrt (`environment`). |
| `process`, TypeScript or JavaScript | Node.js libraries. The only kind the catalog accepts from community repositories. |
| `process`, Rust | A native binary, fastest start. |
| `wasm` | One portable sandboxed `.wasm` file, no native code, no file system, HTTP only when granted. |
| `http` | The logic already runs as a service. |
| `mcp` | Wrap an existing MCP server as a plugin. |

## Start from the scaffold

<!-- check: sh -->
```sh
graphrt plugin new acme --lang python
graphrt plugin info acme --plugins .
# => node acme.greet
graphrt nodes --plugins . --kind acme.greet
# => length: integer
graphrt run acme/example.yaml --plugins acme --input who=World
# => Hello, World!
```

`--lang` is `python`, `typescript` or `rust`. The scaffold has the manifest,
the plugin code, the vendored SDK file and an `example.yaml` that runs.
Rename the kind, change the code, keep `example.yaml` working.

## The loop

1. Edit the manifest and the code. The manifest is strict: unknown keys are
   errors. Fields are in [references/manifest.md](references/manifest.md).
2. `graphrt plugin info <name> --plugins <dir>`: the manifest loads and the
   node kinds are what you expect. `graphrt plugin list --plugins <dir>`
   shows load errors.
3. `graphrt validate example.yaml --plugins <dir>`, then
   `graphrt run example.yaml --plugins <dir> --input ...`.
4. Unit test the code with the language's own test runner (no network, fake
   clients), and keep one workflow that runs the plugin end to end.
5. `graphrt plugin install ./<dir>` copies it to `~/.graphrt/plugins`, where
   every workflow finds it without `--plugins`.

Language guides: [references/python.md](references/python.md) (Python and
TypeScript, the process protocol) and [references/wasm.md](references/wasm.md)
(WebAssembly in Rust).

## Rules every plugin keeps

- Never write to stdout in a process plugin: stdout carries the protocol. Log
  to stderr.
- Read credentials from environment variables listed in
  `permissions.env`, never from node config or tool arguments. A plugin starts
  with a clean environment.
- Validate config values: workflow templates send numbers and booleans as
  strings, and empty strings happen.
- Fail with a typed error (`kind`: `invalid_input`, `auth_error`,
  `rate_limited`, ...) and say whether it may be retried.
- Declare `effects` on every tool that writes, sends or pays. An agent waits
  for a person before a `send` or `pay` tool.
- Set `min_graphrt_version` when the plugin needs a feature a release added.
- Bump `version` (semver) for every change you ship.

## Ship it

- Any git repository works: users run
  `graphrt plugin install https://github.com/you/repo --rev v1.0.0`
  (`--subdir <dir>` for one plugin of a monorepo).
- To be installable by name (`graphrt plugin install <name>`), publish through
  the graphrt-plugins catalog. Its rules and review are in
  [references/publishing.md](references/publishing.md).
