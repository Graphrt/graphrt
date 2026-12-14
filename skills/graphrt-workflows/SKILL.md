---
name: graphrt-workflows
description: Writes and changes Graphrt workflow YAML files (start inputs, nodes, edges, selectors, templates, branches, iterations, sub workflows, end and answer outputs) and runs them with graphrt run. Use when creating or editing a workflow document, choosing built-in nodes, wiring inputs and outputs, or setting up graphrt.yaml.
license: Apache-2.0
metadata:
  version: "1.0.0"
---

# Graphrt workflows

A workflow is one YAML file. Format version 1 is strict: an unknown key
anywhere is an error, so check every field with `graphrt nodes --kind <kind>`
before you write it.

## Skeleton

<!-- check: workflow hello.yaml -->
```yaml
version: "1"
name: hello
description: Greets someone.
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: name, type: text-input, required: true }
    - id: greet
      type: template-transform
      template: "Hello, {{ name }}."
      variables:
        - { variable: name, value_selector: [start, name] }
    - id: end
      type: end
      outputs:
        - { variable: greeting, value_selector: [greet, output] }
  edges:
    - { source: start, target: greet }
    - { source: greet, target: end }
```

<!-- check: sh -->
```sh
graphrt validate hello.yaml
graphrt run hello.yaml --input name=Ada
# => Hello, Ada.
```

## Rules that catch most mistakes

- Every node has a unique `id` and a `type`. Edges connect ids:
  `{ source: a, target: b }`. A node runs when all its incoming edges are
  resolved and at least one was taken.
- Exactly one `start` node. Its `variables` are the run's inputs. Input types:
  `text-input`, `paragraph`, `select`, `number`, `checkbox`, `json`, `file`,
  `file-list`.
- Reading values: a selector `[node_id, output]` (or `[node_id, output, key, 0]`)
  in fields named `*_selector`, and a template `{{#node_id.output#}}` in text
  fields. `template-transform` is Jinja: its `template` reads the names
  declared in its own `variables`, as `{{ name }}`.
- Output names differ per kind (`template-transform` gives `output`, `llm`
  gives `text`). `graphrt validate` checks the node id of a reference but not
  the output name, and a wrong name renders as empty text. Check names with
  `graphrt nodes --kind <kind>`.
- Namespaces besides node ids: `sys` (`sys.query`, `sys.files`,
  `sys.history`, `sys.user_id`, `sys.run_id`, `sys.workflow_dir`), `env`
  (declared in the document's `env` list) and `conversation`.
- Outputs: an `end` node gives named outputs (`outputs` with
  `value_selector`), an `answer` node streams text to the user. A chat
  workflow ends in `answer`, a batch job in `end`.
- Branch nodes pick an edge by `handle`: `if-else` gives its `case_id`s and
  `false`, `question-classifier` its class ids, `human-input` its action ids.
  Merge branches with `variable-aggregator`.
- Nodes inside an `iteration` or `loop` set `parent: <container id>`, and the
  body starts at an `iteration-start` or `loop-start` node.
- Any node can take `retry`, `timeout_ms` and `on_error`
  (`fail`, `fail-branch`, or `default-value` with `values`).
- YAML 1.2 booleans: only `true` and `false`. Quote `version: "1"`, and quote
  a `handle: "false"` and operators such as `"≥"`.
- Keys starting with `x-` are free for tools and ignored by the runtime.

## Writing a workflow

1. List what the run takes (start inputs) and what it gives (end outputs or
   an answer).
2. Pick nodes from `graphrt nodes`. Prefer a built-in over a `code` node:
   `if-else`, `list-operator`, `template-transform`, `text-check`,
   `rule-check`, `assert`, `delay`, `http-request`. See [references/nodes.md](references/nodes.md).
3. Write the file, then `graphrt validate <file>` until it is clean.
4. Run it with inputs (`--input`, `--inputs-json`), see
   [references/running.md](references/running.md).
5. For a model node, write the workflow so it can also be tested without a
   model (see the `graphrt-debugging` skill).

Patterns for common use cases (routing, batches, approval, HTTP APIs,
structured extraction, sub workflows, error branches) are in
[references/patterns.md](references/patterns.md).

## Editor support

Put this line at the top of a workflow for completion and inline errors:

<!-- check: skip a comment line, not a workflow -->
```yaml
# yaml-language-server: $schema=https://raw.githubusercontent.com/Graphrt/graphrt/main/schema/workflow-v1.schema.json
```

With plugins, generate a schema that knows their node kinds:
`graphrt schema --plugins ./plugins > .graphrt/workflow.schema.json`.
