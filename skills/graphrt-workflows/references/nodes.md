# Built-in nodes

What each built-in kind is for, its main fields and its outputs. This is a
map, not the contract: `graphrt nodes --kind <kind>` lists every field of the
installed build, and `docs/workflow-format.md` in the Graphrt repository
explains each one.

## Input and output

| Kind | Main fields | Outputs |
| --- | --- | --- |
| `start` | `variables: [{variable, type, required, default, options, max_length, label}]` | one per variable |
| `end` | `outputs: [{variable, value_selector}]` | the run's outputs |
| `answer` | `answer` (a template) | `answer`, streamed to the user |
| `human-input` | `prompt`, `form.fields`, `actions: [{id, title}]`, `expire_after_ms`, `on_expire` | the form values and `action`, branches by action id |

## Logic

| Kind | Main fields | Outputs |
| --- | --- | --- |
| `if-else` | `cases: [{case_id, logical_operator, conditions}]` | branches by `case_id`, else `false` |
| `iteration` | `iterator_selector`, `output_selector`, `is_parallel`, `parallel_nums`, `error_handle_mode` | `output` (one per item). Body: `iteration-start` plus nodes with `parent` |
| `loop` | `loop_count`, `loop_variables`, `break_conditions`, `logical_operator` | the loop variables, `loop_round`. Body: `loop-start`, optional `loop-end` |
| `workflow` | `workflow` (file name without extension), `inputs` | the child's outputs |
| `delay` | `seconds`, or `min_seconds` and `max_seconds` (a random wait between them); numbers or templates | `waited_ms`, `waited_seconds` |

## Transform

| Kind | Main fields | Outputs |
| --- | --- | --- |
| `template-transform` | `template` (Jinja), `variables` | `output` |
| `variable-aggregator` | `variables: [[node, output], ...]` | `output`, the first value that is not null |
| `assigner` | `items: [{variable_selector, operation, input_type, value}]` | changes `conversation` or loop variables |
| `list-operator` | `variable`, `filter_by`, `order_by`, `limit`, `extract_by` | `result`, `first_record`, `last_record` |
| `text-check` | `text`, `forbid`, `require`, `paragraphs`, `on_fail` | `passed`, `issues`, `notes`, `fixed` |
| `fact-set` | `facts: [{id, label, value, unit, source: {query, file, row, column}}]`, `on_missing` | `facts`, `count`, `skipped`, `listing` |
| `rule-check` | `values`, `rules: [{id, when, for_each, severity, message}]`, `on_fail` | `passed`, `flags`, `errors`, `warnings`, `notes` |
| `assert` | `values`, `checks: [{id, that, message, actual}]` (each `that` must be true or the run fails) | `passed`, `checked`, `results`, `notes` |

## Models

| Kind | Main fields | Outputs |
| --- | --- | --- |
| `llm` | `model`, `prompt_template`, `context`, `memory`, `vision`, `structured_output_enabled`, `structured_output` | `text`, `structured_output`, `usage`, `finish_reason` |
| `agent` | `model`, `instruction`, `query`, `tools`, `max_iterations`, `require_approval`, `skills`, `subagents` | `text`, `tool_calls`, `files`, `usage` (see the `graphrt-agents` skill) |
| `question-classifier` | `model`, `query_variable_selector`, `classes: [{id, name}]`, `fallback_class` | `class_id`, `class_name`, branches by class id |
| `parameter-extractor` | `model`, `query`, `parameters: [{name, type, description, required}]`, `reasoning_mode` (`function_call` by default, `prompt` for Claude Opus and Sonnet 5.5 and later and Fable and Mythos 5.1 and later, which refuse a forced tool) | one per parameter, `__is_success`, `__reason` |

`model` is `{ provider, name, completion_params, fallbacks }`.

## Integration and knowledge

| Kind | Main fields | Outputs |
| --- | --- | --- |
| `http-request` | `method`, `url`, `headers`, `params`, `authorization`, `body`, `timeout` | `status_code`, `body`, `text`, `headers`, `json`, `files` |
| `code` | `code_language` (`javascript` or `python3`), `code`, `variables`, `outputs` | the declared outputs |
| `tool` | `provider_id`, `tool_name`, `tool_parameters` | `text`, `json`, `files` |
| `document-extractor` | `variable_selector` (a file or file list) | `text` |
| `knowledge-retrieval` | `query_variable_selector`, `dataset_ids`, `retrieval_mode`, `multiple_retrieval_config` | `result` (chunks) |
| `knowledge-index` | `dataset_id`, `operation`, `document` or `documents_selector` | `stored`, `skipped`, `removed`, `document_ids` |
| `knowledge-list` | `dataset_id`, `limit`, `after` or `document_id` | `documents`, `next`, `document` |

JavaScript `code` runs sandboxed with no file system, network or modules.
`python3` code needs a sandbox service, or `--allow-python-subprocess` for
trusted workflows only. Reach for `code` last.

## Checks without a model

A draft gate that needs no model call:

<!-- check: workflow gate.yaml -->
```yaml
version: "1"
name: gate
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: draft, type: paragraph, required: true }
        - { variable: total, type: number, required: true }
    - id: words
      type: text-check
      text: [start, draft]
      forbid:
        - { text: "guaranteed", message: "do not promise results" }
    - id: numbers
      type: rule-check
      values: { total: [start, total] }
      rules:
        - id: negative_total
          when: total is number and total < 0
          severity: error
          message: "The total is negative ({{ total }})."
    - id: end
      type: end
      outputs:
        - { variable: text_ok, value_selector: [words, passed] }
        - { variable: numbers_ok, value_selector: [numbers, passed] }
        - { variable: notes, value_selector: [words, notes] }
  edges:
    - { source: start, target: words }
    - { source: words, target: numbers }
    - { source: numbers, target: end }
```

<!-- check: sh -->
```sh
graphrt run gate.yaml --input draft="Results guaranteed" --input total:=-5 -o json
# => do not promise results
```

## Nodes from plugins

Plugin kinds are named `<plugin>.<kind>`, for example `sentiment.analyze`.
`graphrt nodes --plugins DIR` lists them with the built-ins. Writing one is
in the `graphrt-plugins` skill.
