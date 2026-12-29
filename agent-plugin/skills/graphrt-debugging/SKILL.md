---
name: graphrt-debugging
description: Reads graphrt validation diagnostics, run failures, error types and exit codes, fixes plugins that do not load, and tests workflows offline with graphrt eval and replayed model responses. Use when graphrt validate or graphrt run fails, a node errors, a plugin is missing, or when adding tests or CI checks to a Graphrt project.
license: Apache-2.0
metadata:
  version: "1.0.0"
---

# Debugging and testing Graphrt

Work from the binary's own reports, never from guesses. Three commands cover
most problems:

| Problem | Command |
| --- | --- |
| The document is wrong | `graphrt validate <file> --format json` |
| A run fails or does the wrong thing | `graphrt run <file> ... -o events` |
| A plugin node or tool is missing | `graphrt plugin list --plugins <dir>` |

## Validation

`graphrt validate` reports every problem at once with a code, a document path,
a line and column and often a suggestion. Fix errors from the top: a broken
node often causes the errors after it.

<!-- check: invalid typo.yaml unknown-field -->
```yaml
version: "1"
graph:
  nodes:
    - { id: start, type: start }
    - { id: greet, type: template-transform, templat: "Hello" }
    - { id: end, type: end, outputs: [{ variable: text, value_selector: [greet, output] }] }
  edges:
    - { source: start, target: greet }
    - { source: greet, target: end }
```

<!-- check: sh -->
```sh
graphrt validate typo.yaml || true
# => did you mean `template`?
```

The codes and their usual fixes are in
[references/errors.md](references/errors.md). Validation does not load
tools, skills, MCP servers, knowledge bases or model keys: those fail at run
time.

## Run failures

The exit code says what happened: 0 success, 1 the run failed, 2 invalid
workflow or usage, 3 paused for a person (not an error), 4 aborted or timed
out, 5 an eval gate failed. A failed run prints the node's error type and
message:

<!-- check: workflow needs-crm.yaml -->
```yaml
version: "1"
name: needs-crm
graph:
  nodes:
    - { id: start, type: start }
    - id: agent
      type: agent
      model: { provider: openai, name: gpt-5.4-mini }
      query: "{{#sys.query#}}"
      tools: [crm/find_customer]
    - { id: answer, type: answer, answer: "{{#agent.text#}}" }
  edges:
    - { source: start, target: agent }
    - { source: agent, target: answer }
```

<!-- check: sh -->
```sh
graphrt run needs-crm.yaml --sys query=hi || test $? -eq 1
# => tool_not_found: unknown tool provider `crm`
```

`-o events` prints every engine event as one JSON line: which node started,
what it received, each chunk, retries, tool calls and the error. Filter them
with `jq`, for example
`graphrt run app.yaml -o events | jq -c 'select(.type == "node_failed")'`.
Error types and their fixes: [references/errors.md](references/errors.md).

## Plugins that do not load

A plugin that fails to load is skipped with a warning, so the workflow then
fails with `unknown-node-type` or `tool_not_found`.

1. `graphrt plugin list --plugins <dir>` shows each plugin with its load
   error (bad manifest key, wrong `min_graphrt_version`, missing variable of
   `plugin_env`).
2. `graphrt plugin info <name> --plugins <dir>` shows the node kinds it
   declares.
3. A process plugin that crashes or prints to stdout fails with
   `plugin_crashed` or `plugin_protocol`. The error carries the end of its
   stderr. Run the plugin's own tests, and never print to stdout.

## Tests

Lock behaviour in with `graphrt eval` test cases, and run model workflows
offline with recorded responses. See
[references/testing.md](references/testing.md).
