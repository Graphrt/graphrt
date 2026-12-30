# Errors and their fixes

## Validation codes

| Code | Usual cause | Fix |
| --- | --- | --- |
| `syntax` | YAML or JSON that does not parse | Fix indentation, quote values with `: ` or `#` |
| `unknown-field` | A key the node kind does not have, often a typo | Use the suggestion, check `graphrt nodes --kind <kind>` |
| `missing-field` | A required field is absent | Add it |
| `invalid-value`, `invalid-config` | A value of the wrong type or outside its range | Read the message, check the field's schema in `graphrt nodes --kind <kind> --json` |
| `unknown-node-type` | A kind this build does not have, or a plugin that did not load | `graphrt nodes`, pass `--plugins`, see "Plugins that do not load" |
| `unknown-node` | An edge or selector names a node id that does not exist | Fix the id |
| `unknown-reference` | A template or selector starts with a node id that does not exist | Fix the id, or use `sys`, `env`, `conversation` |
| `unknown-handle` | An edge `handle` the source node cannot select | Use a `case_id`, class id, action id, `false`, `source` or `fail-branch` |
| `duplicate-node`, `duplicate-edge` | Two nodes with one id, or the same edge twice | Rename or remove |
| `invalid-parent`, `cross-scope-edge` | A container body node without `parent`, or an edge across a container boundary | Set `parent`, start the body at `iteration-start` or `loop-start` |
| `prompt-file` | A prompt `file` is missing or empty | Fix the path, relative to the workflow file |
| `deprecated` (warning) | An old spelling such as `sourceHandle` | Use the spelling the message names |
| `dead-edge` (warning) | An edge that can never be taken | Remove it, or add `on_error: {strategy: fail-branch}` for a `fail-branch` edge |

Examples of the common ones:

<!-- check: invalid wrong-id.yaml unknown-node -->
```yaml
version: "1"
graph:
  nodes:
    - { id: start, type: start }
    - { id: end, type: end, outputs: [] }
  edges:
    - { source: start, target: finish }
```

<!-- check: invalid wrong-handle.yaml unknown-handle -->
```yaml
version: "1"
graph:
  nodes:
    - { id: start, type: start, variables: [{ variable: n, type: number }] }
    - id: check
      type: if-else
      cases:
        - case_id: big
          conditions: [{ variable_selector: [start, n], comparison_operator: ">", value: "10" }]
    - { id: yes, type: answer, answer: "big" }
    - { id: no, type: answer, answer: "small" }
  edges:
    - { source: start, target: check }
    - { source: check, target: yes, handle: big }
    - { source: check, target: no, handle: small }
```

<!-- check: invalid wrong-output.yaml unknown-reference -->
```yaml
version: "1"
graph:
  nodes:
    - { id: start, type: start, variables: [{ variable: name, type: text-input }] }
    - id: greet
      type: template-transform
      template: "Hi {{ name }}"
      variables: [{ variable: name, value_selector: [start, name] }]
    - { id: answer, type: answer, answer: "{{#greeting.output#}}" }
  edges:
    - { source: start, target: greet }
    - { source: greet, target: answer }
```

Validation checks that the node exists, **not** that it has the output you
name. A wrong output name renders as empty text:

<!-- check: workflow empty-answer.yaml -->
```yaml
version: "1"
graph:
  nodes:
    - { id: start, type: start, variables: [{ variable: name, type: text-input }] }
    - id: greet
      type: template-transform
      template: "Hi {{ name }}"
      variables: [{ variable: name, value_selector: [start, name] }]
    - { id: answer, type: answer, answer: "[{{#greet.text#}}]" }
  edges:
    - { source: start, target: greet }
    - { source: greet, target: answer }
```

<!-- check: sh -->
```sh
graphrt run empty-answer.yaml --input name=Ada
# => []
```

`template-transform` gives `output`, not `text` (the `llm` and `agent` nodes
give `text`). When a value comes out empty, compare the name with
`graphrt nodes --kind <kind>`, and look at the producing node's `outputs` in
`graphrt run ... -o events`.

<!-- check: invalid missing-plugin.yaml unknown-node-type -->
```yaml
version: "1"
graph:
  nodes:
    - { id: start, type: start }
    - { id: mood, type: sentiment.analyze, text: "great" }
  edges:
    - { source: start, target: mood }
```

## Run error types

A failed node reports an `error_type` (in the error line, the `node_failed`
event, the API response and `graphrt eval` results).

| Error type | Usual cause | Fix |
| --- | --- | --- |
| `invalid_input` | A start input is missing or of the wrong type, or a node got a value it cannot use | Check `--input` names and types (`key:=json` for numbers and lists) |
| `tool_not_found` | A tool provider was not loaded | Pass `--mcp`, `--plugins` or `--workspace`, check `graphrt plugin list` |
| `skill_not_found` | An agent lists a runtime skill that is not installed | `graphrt skill list`, `graphrt skill install <dir>` |
| `tool_context_denied` | `tool_context` for a provider that may not receive it | The plugin needs `permissions.secrets` and `--trust-plugin <name>` |
| `limit_exceeded` | A step, token, cost, depth or size limit | Raise the budget or make the workflow cheaper |
| `price_missing` | A cost budget is set and a model or tool has no price | Add `prices` to the providers file |
| `timeout` | A node's `timeout_ms` or the run's `--timeout-ms` passed | Raise it or add `retry` |
| `timeout_no_response` | An `http-request` connected, but the site sent no response in time (often the site blocks the server's address) | Check from another network, ask the site to allow the address, add `retry` |
| `connect_timeout`, `connection_refused`, `dns` | An `http-request` could not connect in time, was refused, or the name did not resolve | Check the host and port; the message ends with `Detail teknis:` and the original error |
| `model_context_length` | The conversation is too large for the model even after trimming | Lower `memory.window.size`, set `context_window` |
| `model_bad_request` | The provider refused the request, for example `temperature`, `top_p` or `top_k` on Claude 4.7 and later, or a `parameter-extractor` in `function_call` mode on Claude Opus or Sonnet 5.5 and later, or Fable or Mythos 5.1 and later | Remove the parameter, or set `reasoning_mode: prompt`. Not retried, and it never moves on to a fallback |
| `content_filter` | The provider refused the content | Change the prompt, not retried |
| `structured_output`, `model_decode` | The model's answer did not match the schema or could not be read | Simplify the schema, add `retry`. Lower the temperature only on a model that takes one: Claude 4.7 and later (every Claude 5 model too) refuse it |
| `http_client`, `egress_blocked` | An HTTP error, or a private address without `--allow-private-network` | Check the URL and the flag |
| `plugin_start`, `plugin_crashed`, `plugin_protocol` | A process plugin did not start, exited, or wrote something that is not protocol to stdout | Read the stderr tail in the message, run the plugin's own tests |
| `missing_service` | A node needs a host service this run lacks (a knowledge base, a sandbox) | Pass `--knowledge`, or `--allow-python-subprocess` for trusted `python3` code |

Errors a plugin raises keep the plugin's own `kind` (`auth_error`,
`rate_limited`, ...). Retryable errors (rate limits, 5xx, network) are retried
when the node has `retry`.

## Other messages

| Message | Fix |
| --- | --- |
| `environment variable ... is not set` | A provider that a node, a fallback or `--model` uses has no `api_key_env` value: put it in `.env` (a provider nothing uses does not need it) |
| The env file is refused | `chmod 600 .env` |
| `needs graphrt X or newer` | Upgrade graphrt, or use an older version of the plugin |
| Exit code 3 | The run paused for a person: resume with `--resume <snapshot> --resume-input node=json` |
