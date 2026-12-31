# Workflow format

A workflow is a JSON or YAML document. YAML is parsed with YAML 1.2 boolean
rules: only `true` / `false` are booleans, so `yes`, `no`, `y`, `n` stay strings.

This page describes **format version 1**, which is frozen (see
[Stability](#stability)). Its JSON Schema is
[`schema/workflow-v1.schema.json`](../schema/workflow-v1.schema.json); see
[editor setup](#editor-setup).

```yaml
version: "1"                 # document format version
name: my-workflow            # optional
description: ...             # optional
pii_guard: block             # optional: default of every node that calls a model, see "Personal data in the model input"
env:                         # optional: variables read as {{#env.NAME#}}
  - { name: API_TOKEN, type: secret }            # value supplied by the host
  - { name: REGION, type: string, value: eu-west-1 }
conversation:                # optional: variables read as {{#conversation.NAME#}}
  - { name: summary, type: string, value: "" }
graph:
  nodes: [ ... ]
  edges: [ ... ]
```

`version` may be omitted (it means `"1"`); any other value is rejected, so a
document written for a newer format fails clearly instead of half-working.

## Strictness

v1 documents are strict: an unknown key anywhere (document, `graph`, node,
edge, `retry`, `on_error`, variable declarations, node config) is an error,
reported with a "did you mean" suggestion. Node configs are checked against
the node kind's catalog schema (`graphrt nodes --kind <kind> --json`). A
plugin node whose config schema does not set `additionalProperties: false`
accepts any config key.

Keys starting with `x-` are free for tools (editor state, node positions,
comments) at every level that has fixed keys: the document, `graph`, nodes and
edges. The runtime ignores them; they are not part of the run fingerprint and
are not kept when graphrt re-serializes a document. The builder keys `desc`,
`selected`, `position`, `positionAbsolute`, `width`, `height`,
`sourcePosition`, `targetPosition`, `zIndex`, `isInIteration` and `isInLoop`
are ignored on nodes too; new tools should use `x-` keys.

## Import layout

The loader also accepts nodes in the `{id, parentId, data: {type, title, ...}}`
layout, camelCase `sourceHandle` on edges, and documents nested under a
top-level `workflow` key (with `environment_variables` /
`conversation_variables`). Documents with a top-level `workflow` or `app` key,
and nodes wrapped in `data`, are read leniently: unknown keys are ignored, so
documents exported by other tools load unchanged. The JSON Schema describes
the strict layout only.

## Deprecated spellings

Accepted, with a warning from `graphrt validate`:

| Deprecated | Use |
| --- | --- |
| `environment_variables`, `conversation_variables` | `env`, `conversation` |
| `value_type` in `env` / `conversation` declarations | `type` |
| node `parentId`, `container_id`, `iteration_id`, `loop_id` | `parent` |
| node `error_strategy`, `default_value` | `on_error` |
| node `retry_config` | `retry` |
| edge `sourceHandle`, `source_handle` | `handle` |
| loop variable `label`, `var_type`, `value_type` | `name`, `type`, `input_type` |

## Reserved names

These keys are reserved for future versions and rejected today: top-level
`imports`, `inputs`, `outputs`, `triggers`, `metadata`, `requires`,
`subgraphs`; node-level `disabled`, `cache`, `metadata` (node configs,
including plugin configs, cannot use them).

## Value types

`string`, `secret`, `number`, `integer`, `float`, `boolean`, `object`, `file`,
`array[any]`, `array[string]`, `array[number]`, `array[boolean]`,
`array[object]`, `array[file]`, `any`.

`secret` values behave like strings for nodes that need them (HTTP auth, code
inputs) but are masked (`******`) in events, logs and templates, and are never
written to snapshots.

## Referencing values

- Selectors: `[node_id, output]`, `[node_id, output, key, 0]` or `"node_id.output.key"`.
  Paths walk into objects (by key), arrays (by index, negative from the end,
  `length`) and files (`name`, `type`, `extension`, `mime_type`, `size`, `url`,
  `transfer_method`).
- Templates: `"Hello {{#start.name#}}"`. A missing value renders as empty
  text. A template that is exactly one placeholder keeps the value's type.
  Resolved values are never parsed again.
- Namespaces: node ids, `sys` (host-provided: `query`, `files`, `history`,
  `user_id`, `run_id`...), `env`, `conversation`.

### Conversation history (`sys.history`)

graphrt keeps no conversation state between runs: a chat host sends the
previous turns with every request, and `llm` / `agent` nodes with `memory`
read them. The contract:

```json
{
  "sys": {
    "query": "And on Friday?",
    "history": [
      { "role": "user", "content": "What's on my calendar Thursday?" },
      { "role": "assistant", "content": "A dentist appointment at 10:00." }
    ]
  }
}
```

- `sys.history` is an array of `{role, content}` objects, **oldest first**,
  holding the earlier turns only. The current message is **not** in it: it is
  `sys.query`, or a start input the node's prompt / `query` references.
- `role` is `user` (or `human`), `assistant` (or `ai`), or `system`; anything
  else (including `tool`) fails the node with `invalid_input`. `content` is
  text; other values are converted to text (objects and arrays as JSON).
- A missing, `null` or empty history means a fresh conversation. A JSON string
  holding such an array is also accepted (handy for `--sys history=...` on the
  command line); any other type is `invalid_input`.
- `memory: { window: { enabled: true, size: N } }` keeps only the last `N`
  turns (`2N` messages; `N` defaults to 10). Without a window every message is
  sent. A history that is too large for the model is trimmed by
  `context_window` (see below) in builds that have it.
- `memory.variable_selector` reads the history from another variable (default
  `[sys, history]`).
- An `assistant` item may carry `tool_digest`: what the tools of that turn
  did, as text (the `turn_digest` output of an `agent`). `graphrt serve
  --conversations` stores it and sends it back. In builds with the `memory`
  feature it is put in front of the answer as a framed record written by the
  runtime (data, not instructions, at most 2 000 characters), so the next turn
  knows what was looked up or changed. Builds without the feature ignore it.
- `llm`: the history goes after the system prompt, then the current query as a
  user message (`memory.query_prompt_template`, default `{{#sys.query#}}`; not
  added again when a prompt message already references `sys.query`). `agent`:
  instruction, history, then the node's `query`.
- The history is client input. A client can put anything in it, including
  `system` entries, so it can steer its own conversation; do not use the system
  prompt as an authorization boundary (enforce access in tools and data, as in
  [examples/supabase-chatbot](../examples/supabase-chatbot/)).

### Context window (`context_window`)

A long conversation or a long agent loop can outgrow what the model accepts.
`llm` and `agent` nodes keep it inside the window:

```yaml
context_window: auto        # the default, also when the key is absent
```

| Value | Behaviour |
| --- | --- |
| `auto` | When the provider refuses a request for its size (`model_context_length`), the conversation is trimmed and the request is sent once more. With `max_tokens` set, it is also trimmed before a request that passes the limit. No extra model call. |
| `summarize` | As `auto`, and a model first rewrites what is removed into a rolling summary that is carried forward. |
| `off` | Nothing is trimmed. A refused request fails the node. |

```yaml
context_window:
  max_tokens: 60000        # input tokens allowed (default: none)
  keep_tool_results: 4     # the newest tool results are never replaced (default 4)
  keep_turns: 2            # the newest turns are never removed (default 2, at least 1)
  summarize: true          # or { model: { provider: openai, name: gpt-6-luna } }
```

- Trimming goes in steps, each only while the conversation is still too
  large: results of old tool calls become a placeholder
  (`[tool result removed to save context: 18204 characters]`), the oldest
  model turns that called tools are removed whole, a tool result that alone
  takes more than a quarter of the room is cut in the middle, then the largest
  remaining tool results are cut further, and only then the oldest turns of
  the conversation are removed whole. Tool output goes before what the user
  said.
- A tool call is never parted from its result. Always kept: system messages,
  the current request, the newest turns with their tool results, and the
  instructions of skills the agent loaded. In an `llm` node only the history
  (`memory`) is ever removed, never a message of `prompt_template`.
- The model is told what was removed in a note in front of the first user
  message. A summary is placed there too, marked as background information.
  It never becomes part of the system prompt. The summary covers the removed
  turns and the results that became placeholders.
- Without `max_tokens` nothing is estimated or trimmed until a provider
  refuses a request. There is no table of model sizes: the window is read from
  the provider's refusal when it names one in tokens, kept for the rest of the
  run and remembered by the server for half an hour for later runs of the
  same model. A refusal
  that names no window (for example the error page of a proxy) is answered by
  cutting the request to 70 % of its size, for that run only. A second refusal
  of the same turn fails the node with `model_context_length`.
- `max_tokens` counts input tokens. Sizes are estimates (about 3.5 characters
  per token for Latin text, one token per character otherwise), corrected with
  the token counts the provider reports.
- Each trim emits a `context_trimmed` progress event with `reason`
  (`provider_limit` or `budget`), `budget_tokens`, `before_tokens`,
  `after_tokens`, `placeholders`, `removed_messages`, `cut_results`,
  `summarized`, `fits` (`false` when what must stay is still larger than the
  budget) and, when a summary could not be made, `summary_error` (the kind of
  the error, for example `model_server`). The run then goes on without that
  summary and the note says what the summary does not cover.
- A node whose conversation was trimmed says so in its result: an `agent`
  has the output `context` (`{removed_messages, placeholders, cut_results,
  summarized, unsummarized_messages}`), an `llm` node a warning in its
  metadata. It is there whenever the model was not sent everything, also when
  only results became placeholders or were cut.
- The `tool_calls` output of an `agent` still holds every result in full.
  Only what the model is sent gets smaller.
- A summary costs one model call per trim, at most 16 per node run. Its
  tokens are added to the `usage` of the node. With `summarize.model` the
  removed part of the conversation is sent to that model, tool results and
  arguments included (each cut to a few hundred characters). A summary
  setting that cannot work (an unknown provider, refused credentials) fails
  the node.

The guard is in the default build (cargo feature `context` of the CLI and of
`graphrt-llm`). Builds without it, such as the slim agent builds, send every
message as before, and a document that sets `context_window` to anything but
`off` is refused when it is loaded. The design and the reasons are in
[memory-design.md](memory-design.md).

## Nodes

Every node has:

| Field | Description |
| --- | --- |
| `id` | Unique id (also the namespace of its outputs) |
| `type` | Node kind |
| `title` | Optional label |
| `parent` | Owning `iteration` / `loop` for nodes in a container body |
| `retry` | `{max_retries, interval_ms, backoff}`; applies to every node kind; only retryable errors are retried |
| `timeout_ms` | Per-attempt timeout |
| `on_error` | `{strategy: fail}` (default), `{strategy: fail-branch}`, or `{strategy: default-value, values: {...}}` |

Node configs cannot use these field names or the [reserved names](#reserved-names).

With `fail-branch`, failures follow edges whose `handle` is `fail-branch`;
outputs are `error_message` and `error_type`. With `default-value`, the node
outputs `values` plus `error_message` / `error_type` and continues normally.

## Edges

```yaml
- { source: a, target: b }                   # handle defaults to "source"
- { source: check, target: c, handle: urgent }
- { source: fetch, target: fallback, handle: fail-branch }
```

A node runs once all incoming edges are resolved and at least one was taken.
Branch nodes take only the edges matching their selected handle; other paths
are skipped.

A `handle` must be one the source node can select: `source` for non-branch
nodes, the case ids plus `false` for `if-else`, class ids for
`question-classifier`, action ids for `human-input`, the declared handles of
plugin nodes. `fail-branch` is always accepted; on a node without
`on_error: {strategy: fail-branch}` such an edge is never taken (a warning).

---

### `start`

```yaml
variables:
  - { variable: name, type: text-input, required: true, max_length: 64, label: Name }
  - { variable: tier, type: select, options: [free, pro], default: free }
  - { variable: count, type: number }
```

Types: `text-input`, `paragraph`, `select`, `number`, `checkbox`, `json`,
`file`, `file-list`, or any value type name. Inputs are validated, converted
(`"42"` → `42` for numbers) and output under the start node's id.

### `end`

```yaml
outputs:
  - { variable: summary, value_selector: [llm, text], value_type: string }
```

The run's outputs.

### `answer`

```yaml
answer: "Here you go: {{#llm.text#}}"
```

Output `answer`. LLM tokens referenced by the template stream to the user in
template order.

### `if-else` (branch)

```yaml
cases:
  - case_id: vip
    logical_operator: and          # and | or
    conditions:
      - { variable_selector: [start, tier], comparison_operator: is, value: pro }
      - { variable_selector: [start, count], comparison_operator: "≥", value: "10" }
```

Selects the first matching `case_id`, otherwise handle `false`.

Operators: `contains`, `not contains`, `start with`, `end with`, `is`,
`is not`, `empty`, `not empty`, `in`, `not in`, `all of`, `=`, `≠`, `>`, `<`,
`≥`, `≤`, `null`, `not null`, `exists`, `not exists` (ASCII aliases `==`, `!=`,
`>=`, `<=`, `starts with`, `ends with`). Missing variables count as null.
Numbers compare exactly (no truncation). `value` may contain `{{#..#}}`. For
file lists, `sub_variable_condition: {logical_operator, conditions: [{key, comparison_operator, value}]}`
checks file attributes.

### `template-transform`

```yaml
template: "{% for x in items %}- {{ x }}\n{% endfor %}"
variables:
  - { variable: items, value_selector: [start, items] }
```

Jinja2 (sandboxed: no file access, fuel-limited, 1 MiB output cap). Output `output`.

Filters for reports, on top of the Jinja2 built-ins:

- `grounded(sources)`: the text with currencies the sources never name taken
  out, or an empty text when it states a number the sources do not hold.
- `compare_numbers(reference)`: the numbers of the text against those of a
  reference text (or a list of texts), read and matched as
  [`check: numbers`](#grounded-figures-check-numbers) reads them, with rounding
  both ways (`13.2%` matches `13.19%` and `13.19%` matches `13.2%`). It gives
  `{both, text_only, reference_only, both_count, text_only_count,
  reference_only_count}`: the numbers as written and in order, `both` as the
  text writes them, each number of the reference matched at most once. The
  options of `grounding.numbers` are keyword arguments:
  `compare_numbers(reference, tolerance='exact', ratios_as_percent=true)`.
- `number(decimals=0)`: a number with thousands separated by `,` and a fixed
  number of decimals, rounded half away from zero (`1234567.891 | number` is
  `1,234,568`, `number(2)` is `1,234,567.89`).
- `percent(decimals=2)`: a ratio as a percentage (`0.1234 | percent` is
  `12.34%`, `percent(1)` is `12.3%`).

`number` and `percent` leave a value that is not a number as it is, and a none
renders as an empty text. An evaluation report per section, written section by
section against a reference report:

```yaml
template: |
  {% set c = section | compare_numbers(reference) %}
  Numbers in both: {{ c.both_count }}
  Only in the section: {{ c.text_only | join(', ') or 'none' }}
  Missing from the section: {{ c.reference_only | join(', ') or 'none' }}
variables:
  - { variable: section, value_selector: [write, text] }
  - { variable: reference, value_selector: [start, reference] }
```

`compare_numbers` is in the default CLI and in builds of `graphrt-core` with the
`compare-numbers` feature, `number` and `percent` with the `number-format`
feature (which `rule-check` turns on). The slim agent builds leave them out.

### `variable-aggregator`

```yaml
variables: [[branch_a, output], [branch_b, output]]
# or grouped:
advanced_settings:
  group_enabled: true
  groups:
    - { group_name: text, variables: [[a, text], [b, text]] }
```

Outputs the first non-null value as `output` (or `{group_name: {output}}`).

### `assigner`

```yaml
items:
  - { variable_selector: [conversation, notes], operation: append, input_type: variable, value: [llm, text] }
  - { variable_selector: [conversation, turns], operation: "+=", input_type: constant, value: 1 }
```

Operations: `over-write`, `clear`, `set`, `append`, `extend`, `remove-first`,
`remove-last`, `+=`, `-=`, `*=`, `/=`. All items succeed or none are applied.
The legacy single-assignment shape (`assigned_variable_selector`,
`input_variable_selector`, `write_mode`) is accepted too, also under the kind
name `variable-assigner`.

### `list-operator`

```yaml
variable: [start, products]
filter_by: { enabled: true, conditions: [{ key: price, comparison_operator: "<", value: "50" }] }
order_by: { enabled: true, key: price, value: asc }
limit: { enabled: true, size: 3 }
extract_by: { enabled: false, serial: "1" }
```

Outputs `result`, `first_record`, `last_record`.

### `delay`

Waits before the run goes on: for work that must not go out in a burst (one
message after another to different people, calls to a service with a rate
limit).

```yaml
- { id: pause, type: delay, seconds: 10 }                      # always 10 s
- { id: pause, type: delay, min_seconds: 5, max_seconds: 15 }  # a new pick each time it runs
```

Give `seconds`, or both `min_seconds` and `max_seconds`. With the two, the wait
is picked evenly between them each time the node runs, so the items of an
`iteration` do not go out at a fixed rhythm. Each value is a number from 0 to
86400 (a day) or a template that renders to one, so a person can set the pause
when they start a run:

```yaml
- id: pause
  type: delay
  parent: each
  min_seconds: "{{#start.shortest_pause#}}"
  max_seconds: "{{#start.longest_pause#}}"
```

Outputs `waited_ms` and `waited_seconds`, the wait that was picked. A value
that is not a number, is negative or above a day, or a `min_seconds` above
`max_seconds`, fails the node with `invalid_input` (a written number is refused
when the document is read). The wait counts toward the node's timeout
(`timeout_ms`, or the host's default) like any other work: a `delay` longer
than its timeout fails with `timeout`, so give a long one its own `timeout_ms`.
Cancelling the run ends the wait.

`delay` is in the default CLI and in builds of `graphrt-core` with the `delay`
feature. The slim agent builds leave it out.

### `text-check`

Checks the written text of a value against rules: a model's draft before it
goes out, a report before it is filled into a document, a payload before it is
sent to a model. Business rules live in the workflow (or in a value an earlier
node computed), not in a code node.

```yaml
- id: check
  type: text-check
  text: [write, structured_output]     # a selector, or a list of selectors
  forbid:
    - { name: semicolon, text: ";", message: "split the sentence with a full stop", replace: "." }
    - { text: "Spring Sale", fields: [highlights], message: "the sale has ended" }
    - { pattern: "(?i)\\b(fell|dropped)\\s+(by\\s+)?-\\d", message: "no minus sign after a falling verb" }
  require:                              # a list, or a selector of a computed list
    - { field: summary, text: "12.5%", message: "state the revenue growth (12.5%)" }
  paragraphs: { highlights: 2 }         # an object, or a selector of a computed one
  ignore: ["N/A"]                       # whole texts that require and paragraphs skip
  issues: [[write, unsupported]]        # issues of other checks, counted in
  on_fail: output                       # or error
```

The text of a value is every string and number in it, each with the path of its
field (`summary`, `highlights[1]`, `stores[2].note`), the paths the `grounding`
of the `llm` node reports too. A plain string is the field `text`. With several
values in `text`, each path starts with its selector (`extract.facts.rows[0].note`).

- **`forbid`**: texts that must not appear. Each rule has one of `text` (a
  phrase, matched in any case, with any run of spaces between its words, as
  whole words where it starts or ends with a letter or digit), `pattern` (a
  regular expression in Rust `regex` syntax, without look-around, `(?i)` for any
  case) or `detect` (`email`, or `phone` for numbers written in international
  form with a leading `+`). `fields` limits a rule to some fields, `message` and
  `name` word its issues, and `replace` is what the `fixed` output writes
  instead of a match (`$1` for a group of the pattern). The matched text is part
  of the issue, except for detectors and rules with `redact: true`.
- **`require`**: `{field, text, message?}`. The field must contain the text as
  written. A field covers the fields inside it, so the text of a list is all its
  items. A field the value does not have is skipped.
- **`paragraphs`**: `{field: count}`. A list field must have that many items, a
  text field that many blocks separated by blank lines.
- **`issues`**: lists of issues found elsewhere, such as the `unsupported` items
  of an `llm` node's `grounding` (`{field, number, reason, ...}`) or the `issues`
  of another `text-check`. They are counted in and worded for a reader
  ("31% belongs to Electronics, not Toys").

`forbid`, `require` and `paragraphs` may each be a selector of rules an earlier
node computed from the facts (the key figures a report must state, the names it
must leave out this month). A missing value there means no rules, and a value of
the wrong shape fails the node. A `forbid` or `require` list may also mix
written rules and selectors of computed lists, or hold several selectors, and
the rules are added in order (a list of plain strings stays one selector):

```yaml
forbid:
  - { name: semicolon, text: ";", message: "split the sentence with a full stop" }
  - [prep, banned]          # the names to leave out this month, computed earlier
```

A field is a path where `[*]` stands for any index (`stores[*].note`), and it
covers the fields inside it (`highlights` covers `highlights[1]`).

Outputs: `passed` (bool), `issues` (`[{field, rule, message, found?}]`),
`issues_total`, `notes` (one issue per line, ready for a revision prompt:
`- summary: split the sentence with a full stop (";")`) and `fixed` (the value
with the `replace` of the forbid rules applied, a list of values when `text`
names several). At most 200 issues are reported.

With `on_fail: error` an issue fails the node (kind `text_check`) with the
issues in the error message, so the run stops before anything is sent:

```yaml
- id: guard
  type: text-check
  text: [[extract, rows], [extract, notes]]
  forbid:
    - { detect: email }
    - { detect: phone }
    - { name: local phone, pattern: "(?:^|\\D)08\\d{8,11}(?:\\D|$)", redact: true }
  on_fail: error
```

For a model's draft, `revise` of the `llm` node takes the same rules and asks
the model again while they find issues (see
[Revised answers](#revised-answers-revise)). A separate `text-check` fits a
value no model wrote, a guard, or a check whose `issues` steer an `if-else`.

`text-check` is in the default CLI and in builds of `graphrt-core` with the
`text-check` feature. The slim agent builds leave it out.

### `rule-check`

Checks values against declarative rules, such as the quality checks of a
report's numbers before it goes out. Each rule is an expression, a severity and
a message, so a threshold lives in the workflow instead of a code node:

```yaml
- id: qc
  type: rule-check
  values: { facts: [extract, facts] }    # the names the rules read
  rules:
    - id: few_orders
      when: facts.orders is number and facts.orders < 30
      severity: warning                   # error | warning (default) | info
      section: overview                   # optional, a template
      message: "Only {{ facts.orders }} orders this month: shares are not meaningful."
    - id: negative_store_revenue
      for_each: facts.stores              # checked for every item, as `item` (and `index`, from 0)
      when: item.revenue is number and item.revenue < 0
      severity: error
      section: "{{ item.name }}"
      message: "{{ item.name }} has negative revenue ({{ item.revenue }})."
  on_fail: output                         # or error
```

`when` and `for_each` are expressions and `message` and `section` templates, in
the sandboxed Jinja2 of [`template-transform`](#template-transform): attributes
(`facts.stores`), comparisons, `and`/`or`/`not`, tests (`is number`, `is none`)
and filters (`| length`, `| abs`, `| round(2)`, and `| number` and `| percent`
for messages, see below). A key the data does not have
is undefined, and a value whose selector has nothing is none: both render as an
empty text, a `for_each` over them checks nothing, and values of different kinds
compare by kind (undefined and none below every number, a text above), so a
threshold on a value that may be missing or not a number is guarded with
`is number`.

Messages write numbers with the `number` and `percent` filters of
[`template-transform`](#template-transform): `{{ facts.revenue | number }}` is
`1,234,568` for `1234567.891`, `{{ facts.revenue | number(2) }}` is
`1,234,567.89` and `{{ facts.share | percent }}` is `12.34%` for the ratio
`0.1234` (`percent(1)` for one decimal). Rounding is half away from zero, and a
value that is not a number is left as it is:

```yaml
- id: small_store
  for_each: facts.stores
  when: item.share is number and item.share < 0.05
  message: "{{ item.name }} made {{ item.revenue | number }}, only {{ item.share | percent(1) }} of revenue."
```

Outputs: `flags` (`[{rule, severity, section?, message}]`, in rule order, the
first 200), `passed` (no flag of severity `error`), `errors`, `warnings`,
`infos` (counts of every flag, also past 200) and `notes` (one flag per line: `- [error] Dago: Dago has
negative revenue (-320). (negative_store_revenue)`). With `on_fail: error` a
flag of severity `error` fails the node (kind `rule_check`) with the flags in
the error message; warnings and infos never do. A rule whose expression cannot
be evaluated (a `for_each` that is not a list) fails the node (kind
`invalid_input`), and an expression or template that does not parse is a
validation error of the workflow.

Rules can live in their own workflow file run by a [`workflow`](#workflow)
node, so the quality checks of a report are one file a business reader edits.
`rule-check` is in the default CLI and in builds of `graphrt-core` with the
`rule-check` feature. The slim agent builds leave it out.

### `assert`

A gate in the middle of a workflow. Each check is an expression that must be
true; when one is not, the run stops with the message you wrote and the value
the check saw. Use it for what must hold for the rest of the run to make sense:
an export that returned rows, a total that is not zero.

```yaml
- id: gate
  type: assert
  values: { facts: [extract, facts] }     # the names the checks read
  checks:
    - id: has_rows                        # optional, defaults to `check N`
      that: facts.rows | length > 0       # an expression that must be true
      message: "analytics returned no rows for {{ facts.month }}"   # optional, a template
      actual: facts.rows | length         # optional, what the error shows
    - that: facts.total > 0
      message: "the total must be positive"
```

`that` and `actual` are expressions and `message` is a template, in the
sandboxed Jinja2 of [`template-transform`](#template-transform) (the same as
[`rule-check`](#rule-check)): attributes, comparisons, `and`/`or`/`not`, tests
(`is number`, `is none`) and filters (`| length`, `| abs`, `| round(2)`). A key
the data does not have is undefined and a value whose selector has nothing is
none: both are false in a condition, so a check on a value that is missing
fails instead of passing by accident.

Every check is evaluated, so one failed run names every failed check (the first
10). The error has kind `assertion_failed` and reads like this, the run ends
as failed and `graphrt run` exits with a code other than 0:

```text
assertion failed, 1 of 2 check(s): [has_rows] analytics returned no rows for May (actual: facts.rows | length = 0)
```

After `(actual: ...)` come the values the `that` expression reads (`facts = {...}`,
cut at 200 characters) or, with `actual`, the value of that expression. Without
`message` the error says the expression is not true.

Outputs, when every check holds: `passed` (always `true`, a failed assertion
has no outputs), `checked` (the number of checks), `results` (`[{id, that,
passed}]`) and `notes` (one check per line), so a later node can say what was
verified. A check whose expression cannot be evaluated (adding a text to a
number) fails the node with kind `invalid_input`, and an expression or template
that does not parse is a validation error of the workflow.

`assert` and `rule-check` differ in what an expression means. In `rule-check`,
`when` is the problem and a flag has a severity (warnings and infos let the run
go on, and a failure needs `on_fail: error`). In `assert`, `that` is what must
be true and a failed check always stops the run. To pause between steps use
[`delay`](#delay).

`assert` is in the default CLI and in builds of `graphrt-core` with the
`assert` feature. The slim agent builds leave it out.

### `fact-set`

The figures of a report, each with an id, its value and where it came from. A narrative
cites the ids ([Cited figures](#cited-figures-cite)) and `graphrt trace` follows them back
(see [Provenance](provenance.md)):

```yaml
- id: facts
  type: fact-set
  facts:
    - id: won_value
      label: Value of the deals won
      value: [totals, won_value]            # read from an earlier node
      unit: IDR
      source:                               # all optional, query, file and column are templates
        query: "sum(value) where stage = won"
        file: deals.csv
        row: 1
        column: value
  tables:                                   # one fact per cell of a query result or a file
    - id: sales                             # facts are `sales.<key>.<column>`
      from: [db, data, rows]                # a list of rows (objects)
      key: store                            # the column that names a row (default: the row number)
      columns: [revenue, orders]            # the cells that are facts
      unit: { revenue: IDR }
      max: 200                              # most facts of the table (default 200, at most 5000)
      on_over: error                        # or truncate: keep the first facts, name the rest in `truncated`
  on_missing: error                         # or skip
  capture_sql: true                         # the query a SQL node ran is the source (below)
```

A table gives each cell the id `<id>.<key>.<column>` (characters outside the id set become `_`),
the `row` (from 1) and the `column`, and the `source` of the table (`query`, `file`, ...). Two cells
with one id fail the node (`fact_duplicate`: name a `key` column with distinct values). A table with
more facts than its `max` fails with `fact_limit` rather than lose rows silently.

When the node a fact is read from is a SQL node (a plugin of `postgres`, `mysql`, `sqlite`,
`duckdb`, `clickhouse`, `bigquery`, `snowflake`, `mssql`, `oracle` or `mariadb` with a `sql` or
`query` setting, except `execute`, `schema`, `tables` and `columns`), its statement, `params` and the
database it uses are recorded as the `query`, `params` and `connection` of the source. A fact that
sets its own `query` keeps it, and `capture_sql: false` turns this off. Parameters are the templates of
the node, rendered when the fact is collected, and a parameter that is a secret shows as `[secret]`. The
connection is the plugin and its non secret settings (`host`, `database`, ...); a URL has its user,
password and query string removed. This is done when the document is read.

The source of a fact is its `node` (the node `value` names, or `source.node`), the `query`,
`file`, `row` and `column` you give, and `at`, the UTC time the node collected it. A fact
whose value is missing fails the node (kind `fact_missing`), or with `on_missing: skip` is left
out and named in `skipped`. Ids use letters, digits, `_`, `-` and `.`.

Outputs: `facts` (`[{id, label?, value, unit?, source}]`), `count`, `skipped`, `truncated` and `listing`
(`[[won_value]] Value of the deals won: 245500000 IDR`, one fact per line, to put in a prompt).
`fact-set` is in the default CLI and in builds of `graphrt-core` with the `fact-set` feature.
The slim agent builds leave it out.

### `iteration` (container)

```yaml
- id: each
  type: iteration
  iterator_selector: [start, items]
  output_selector: [work, result]
  is_parallel: true
  parallel_nums: 5                   # max 100
  error_handle_mode: terminated      # terminated | continue-on-error | remove-abnormal-output
  max_failed_ratio: 0.2              # optional, 0 to 1
  flatten_output: true
- { id: each_start, type: iteration-start, parent: each }
- { id: work, type: llm, parent: each, ... }   # reads {{#each.item#}} and {{#each.index#}}
```

Output `output`: one result per item, in input order.

`error_handle_mode` decides what a failed item does. `terminated` fails the
node at the first failure and cancels the items still running.
`continue-on-error` puts `null` in the item's place in `output`;
`remove-abnormal-output` leaves the item out. In both, output `errors` lists
every failed item in input order, for example
`[{"index": 1, "error_type": "timeout", "error": "..."}]`, and is empty when
none failed.

`max_failed_ratio` fails the node with error type `failed_ratio_exceeded` when
the share of failed items is above it: with `0.2`, 2 failures in 10 items
pass and 3 fail the node. It stops as soon as the share is out of reach and
cancels the items still running, and its message names the last failed item's
error. `0` fails on the first failure. Unset, any number of items may fail.
It has no effect in `terminated` mode.

When the run's token or cost budget stops the run while items are running, the
items that finished are not lost: the node reports them in an
`iteration_partial` progress event, `{"total": 6, "items": [{"index": 0,
"output": ...}, ...]}` in input order, and `graphrt run` prints them with the
failure (`partial` in `-o json`). The slim builds leave this out (cargo
feature `parallel-budget`). Under a budget, parallel items wait for each
other's model calls rather than run past it (see the `agent` node, budgets).

### `workflow`

Runs another workflow as one step. Nothing is left to a model: the node always
starts the named workflow with the given inputs and waits for it.

```yaml
- id: each_store
  type: iteration
  iterator_selector: [start, stores]
  output_selector: [store_report, summary]
  is_parallel: true
  parallel_nums: 5
- { id: each_store_start, type: iteration-start, parent: each_store }
- id: store_report
  parent: each_store
  type: workflow
  workflow: store-report          # store-report.yaml next to this workflow
  inputs:
    store: "{{#each_store.item#}}"
    month: "{{#start.month#}}"
```

`workflow` is a workflow name: the file name without its extension
(`store-report.yaml`, `.yml` or `.json`). `graphrt run` reads it from the
folder of the workflow file (or from `--workflows DIR`), `graphrt serve` runs
the one it serves under that name, and `graphrt bundle build` carries it.
`inputs` are the child's start inputs: values, or templates whose placeholders
are rendered (a string that is exactly one placeholder keeps the value's type,
so a whole object or list passes through). `graphrt validate` and `graphrt run`
check them against the child's `start` variables before anything runs: an
input the child does not declare, or a required one left out, is an error.

The outputs are the child's run outputs (what its `end` and `answer` nodes
give) under their own names, here `{{#store_report.summary#}}`.

The child is a child run of the same run, as the `subagents` of an `agent` are:
it gets its inputs, the parent's `sys` values (`sys.workflow_dir` included) and
its own `env`, nothing else of the parent. It shares the run's step and token
budgets, deadline and depth limit (`max_depth`, default 8: a workflow that
runs itself, directly or through another, fails with `limit_exceeded` there
instead of running for ever). A child that pauses (a `human-input`, a tool
that needs approval) pauses the run, with frame qualified keys such as
`each_store[2]/store_report.store-report[0]/review`, and resuming the run
resumes the child where it stopped. A failed child fails the node with the
child's error type, and the node's `on_error` applies. Inside an `iteration`
every item starts its own child. Cargo feature `subagents`, in the default
build.

### `loop` (container)

```yaml
- id: refine
  type: loop
  loop_count: 5
  loop_variables:
    - { name: draft, type: string, input_type: constant, value: "" }
    - { name: source, type: string, input_type: variable, value: [start, text] }
  break_conditions:
    - { variable_selector: [refine, draft], comparison_operator: contains, value: DONE }
  logical_operator: and
- { id: refine_start, type: loop-start, parent: refine }
- { id: stop, type: loop-end, parent: refine }     # optional: reaching it breaks the loop
```

Body nodes update loop variables with an `assigner` targeting `[refine, draft]`.
Outputs: the loop variables and `loop_round`.

### `human-input` (branch, pauses)

```yaml
prompt: "Approve {{#start.amount#}}?"
form:
  fields:
    - { name: note, label: Comment, type: text, required: false }
actions:
  - { id: approve, title: Approve }
  - { id: reject, title: Reject }
expire_after_ms: 86400000      # optional; reported to the host as `timeout_ms`
on_expire: { action: reject }  # optional: `stop` (default) or an action to answer with
card: "{{#review_card.data#}}"   # optional: a UI block (see "UI blocks") shown with the question
```

Pauses the run with kind `human_input`. Resume with
`{"action": "approve", "values": {"note": "..."}}`; the node outputs the values
and `action`, and follows the edges whose handle is the action id.

Expiry is up to the host. The pause data reports the time limit as
`timeout_ms` (`null` without `expire_after_ms`) and what should happen then as
`on_expire`: `{"kind": "stop"}` (the default, also written `on_expire: stop`)
or `{"kind": "answer", "action": "reject"}`, meaning: resume with that action
and the fields' defaults, as a person picking it would. `on_expire` must name
one of the node's actions (`submit` when it sets none). The engine itself never
expires a request: `graphrt run`, the gateway and a plain `graphrt serve` keep
the run paused until someone resumes it. `graphrt serve --expire-approvals`
carries `on_expire` out (see [monitoring](monitoring.md#requests-that-expire)),
and so does an embedding host that enforces deadlines (such as graphrt
Desktop).

With `card`, the pause data also has `card`: the UI block itself (inline or the
referenced value; `null` when it is not a block). Hosts that render it answer
with the card action's id as `action` and the card's input values as `values`,
so the card's submit actions use the node's action ids; leave `form` empty so
every card input becomes an output.

### `tool`

```yaml
provider_id: mcp:github          # a ToolRegistry provider
tool_name: create_issue
tool_parameters:
  title: { type: mixed, value: "Bug: {{#start.title#}}" }
  repo: { type: constant, value: acme/app }
  labels: { type: variable, value: [classify, labels] }
ignore_tool_errors: false
tool_context:                    # optional: per-run values sent beside the arguments
  scope: "{{#sys.user_id#}}"
```

Outputs `text`, `json`, `files` (the files a native tool returned in its
result, for example `files/write`).

`tool_context` works as on the `agent` node, for the one provider of the
node: the values reach the tool without being part of the arguments, events
or outputs, and only a provider that accepts them gets them (the workspace
tools take the user's directory this way with `--workspace-per-user`). Any
other provider fails the node with `tool_context_denied`.

A tool with a price (`image/generate` with a `per_image` price, see
[files-and-images.md](files-and-images.md#prices-and-the-cost-budget)) is told what
the run's cost budget leaves and refuses a call it cannot afford before
making it. What the call cost is charged to the budget and reported as
`usage.cost_micros` of the node.

A refusal has the same error type as a model call's. A call the run cannot
afford stops the run with `limit_exceeded`, also with `ignore_tool_errors`
and in an `agent` node, and a call without a price fails the node with
`price_missing`. So an app can tell "not enough credit" from a failed tool
(`tool_error`) by the run's `error_type` alone.

### `llm`

```yaml
model:
  provider: openai               # a ModelRegistry provider name
  name: gpt-6-luna
  completion_params: { reasoning_effort: none, temperature: 0.2, max_tokens: 800 }
prompt_template:
  - { role: system, text: "You are helpful. Context: {{#context#}}" }
  - { role: user, text: "{{#sys.query#}}" }
context: { enabled: true, variable_selector: [search, text] }
vision: { enabled: true, variable_selector: [sys, files] }
memory: { window: { enabled: true, size: 10 }, variable_selector: [sys, history] }   # see "Conversation history"
structured_output_enabled: true
structured_output: { schema: { type: object, properties: { score: { type: number } } } }
context_window: auto            # optional (default auto): see "Context window"
pii_guard: block                # optional (default off): see "Personal data in the model input"
```

Streams `text` (and `reasoning`). Outputs `text`, `reasoning`, `usage`,
`finish_reason`, and `structured_output` when enabled. `{{#context#}}` inserts
the context value as data.

The schema reaches the model in the provider's own structured output mode
where it has one (OpenAI `response_format`, Gemini `responseSchema`, Claude
`output_config.format`; see [providers](providers.md)), otherwise in the
system prompt; either way the answer is checked against the schema.
DeepSeek takes no schema, so a structured step there needs its JSON mode, see
[providers](providers.md#deepseek).
`completion_params.effort` (`low`, `medium`, `high`, `xhigh`, `max`) sets how
much the model thinks: Anthropic sends it as `output_config.effort`, OpenAI as
`reasoning_effort`. Gemini and Bedrock refuse it. gpt-5.4 and gpt-5.4-mini take
no `max`, and Chat Completions, which graphrt uses, can refuse it on newer
OpenAI models too. Use `xhigh` there. To turn reasoning off on an OpenAI model
that allows it, set `reasoning_effort: none` instead of `effort`. In a step
with tools OpenAI models from gpt-5.4 on refuse `low` to `max`, see
[providers](providers.md#tools-and-reasoning-on-openai-models).

#### Personal data in the model input (`pii_guard`)

`pii_guard: block` checks what the model is about to receive (the prompt after its templates, the
history and the context) for personal data, locally, with no model and no network, so a workflow cannot
forget to put a guard node in front. The `llm`, `agent`, `question-classifier` and
`parameter-extractor` nodes take the key. The same key at the top of the document is the default of
all of them; a node's own `pii_guard` wins.

An `agent` is checked before every turn, so the result of a tool is checked before the model reads
it: with `block` the loop stops there with `pii_detected` (the tool has run, its result is not sent),
and the place says which message it was, for example `1 email (message 3 (tool))`. A tool that
returns customer records needs `pii-mask` in front of the model, or `warn`.

| Value | What happens |
| --- | --- |
| `off` (default) | nothing is checked |
| `warn` | the node runs and its `warnings` list what was found |
| `block` | the node fails before the call, kind `pii_detected`, and nothing is sent |

Found by shape: email addresses, phone numbers (international and Indonesian), NIK (16 digits with a
valid province, date and month), NPWP, payment cards (Luhn) and bank account numbers that follow a
keyword (`rekening`, `account`, ...). The message gives the type, the count and the place, for example
`2 email (message 2 (user))`, never a value, and nothing about a blocked request is captured in the
events. Masked tokens such as `[EMAIL_1]` (the [`pii-mask`](https://github.com/Graphrt/graphrt-plugins)
plugin) are not personal data. Names and addresses have no shape and are not found: use `pii-mask` with
its `terms` for those, and `pii_guard` as the safety net behind it. The check needs the `pii-guard`
feature (the default CLI has it, the slim builds leave it out and refuse `warn` and `block`).
Example: `examples/pii-guard/support-reply.yaml`.

#### Prompt text from a file

A message may take its text from a file instead of `text`, so the people who
write the instructions edit Markdown and never touch the workflow:

```yaml
prompt_template:
  - role: system
    file: ../prompts/store-report.md   # relative to the workflow file
    required: true                     # default: a missing or empty file is an error
    strip_comments: true               # default: <!-- ... --> notes are taken out
  - { role: user, text: "Write the report for {{#start.month#}}." }
```

The file is read when the workflow is loaded (`graphrt run`, `validate`,
`serve`, `eval`), and its text is the message's template, placeholders
included. A missing or empty file is reported like any other error of the
document, at the message's `file`. With `required: false` such a file gives
an empty message. The text becomes part of the loaded document: the
fingerprint of a paused run covers it, so a run is not resumed against a
changed file, and `graphrt bundle build` puts the text in the bundle. A
document handed over as text (an HTTP API, an embedder) has no folder to read
from, so a `file` there is an error.

#### Grounded answers (`grounding`)

A chatbot's answer may state only what its sources hold. With `grounding`, the
answer is checked before it leaves the node (and is not streamed, so only the
checked text reaches anyone):

```yaml
grounding:
  facts: [[sys, chatbot_facts], [lookup, body]]   # what the answer may state; missing values are skipped
  customer: [[start, message]]                     # numbers the customer wrote may be repeated, nothing else
  fallback: "Sorry, I don't have that information yet."   # a template
  confirm: off                                     # or model (see below)
```

The facts are the listed values and the node's own `context` (the passages it
answers from). The prompt is never a source: a builder model may have written
it. The answer is read sentence by sentence; a sentence is left out when it
states a number the sources do not hold (compared by value: `15k` = `15.000` =
`15 ribu` = `fifteen thousand`; `8pm` = `20`; 0, 1 and 2 only before a duration), a number
next to a word the sources give to another number of the same kind ("express is 8k" when
the facts say "8k per kg, express 15k"), a day the facts do not open or close on, a link,
email address or `@handle` the facts do not write, a word the facts do not hold
other than function words and the words any business chat uses, a word only the
customer wrote (their premise: "Delivery is free, right?"), or a bare yes or no.
A currency the sources never name is taken out (`$15k` -> `15k`). A sentence
that says the bot does not know, or that the owner will answer, states nothing.
When no sentence the facts hold is left, `text` is the `fallback` and
`grounded` is `false`, for the workflow or its host to hand over.

The word check is English and Indonesian and lexical, so a paraphrase or an
answer in another language than the facts can be left out although it is true.
`confirm: model` asks the node's model once more, only when the word check left
a sentence out: the facts go numbered, the model names the fact that says each
doubted sentence, and a sentence is kept only when that fact shares a word, a
number or an address with it. Numbers, days, addresses and premises are never
left to the model. Its tokens are part of the node's `usage`.
This call always asks with temperature 0 and a small output limit. A model
that refuses temperature 0 makes the node fail with `model_bad_request`. For
gpt-6-luna set `completion_params: { reasoning_effort: none }` in the step, and
do not use `confirm: model` with Claude 4.7 or later. Set
`reasoning_effort: none` for DeepSeek too: it accepts the call, but its
thinking can use up the output limit, and then the sentence stays left out.

Outputs with `grounding`: `grounded` (bool), `unknown` (the answer says it does
not know something), `draft` (the answer as the model wrote it), `unsupported`
(`[{sentence, reason}]`), and with a confirming call `confirmed` and
`check_usage`. This sentence check reads a text answer: with structured output
use the numbers check below.

#### Grounded figures (`check: numbers`)

A report may word its figures freely, but every figure must come from the
facts. `check: numbers` leaves the words alone and compares every number of
the answer with the numbers of the facts:

```yaml
structured_output_enabled: true
structured_output: { schema: { type: object } }   # optional: every string field is checked
grounding:
  facts: [[figures, json]]                # texts, or JSON whose numbers are taken as they are
  check: numbers
  numbers:
    tolerance: rounding                   # default; or exact
    ratios_as_percent: true               # 13.19% matches the ratio 0.1319, both ways
  on_fail: output                         # keep the answer and report; or fallback (default)
```

- **Rounding**: a number matches a fact that rounds to it at the precision it
  is written with: `13.2%` matches `13.19`, `1.2 million` matches `1,234,567`.
  A number more precise than the facts (`13.21` for `13.2`) is unsupported.
  `tolerance: exact` asks for the value itself.
- **Notation**: `1.234.567` = `1,234,567`, `13,19` = `13.19`, and a number that
  reads both ways (`1.234`) matches either reading. Multipliers are applied
  (`15k`, `15 rb`, `15 ribu`, `2 jt`, `2 juta`, `1.5 million`, `3 miliar`,
  `bn`). Signs are ignored ("down 5%" states `5%`).
- **Words**: `0`, `1` and `2` written alone are words ("2 stores"), and a digit
  glued to letters is a name (`Q3`, `H1`), except after a currency (`Rp15.000`,
  `US$5`).

The facts are the listed values (a JSON value's numbers as they are, a JSON
`1.234` is never a thousand), the node's `context` and the `customer` values.
With structured output every string of `structured_output` is checked, and
`on_fail` must be `output` or `error`. Outputs: `grounded` (bool) and
`unsupported`, `[{field, number, sentence, reason}]` with the path of the field
(`summary`, `stores[2].note`, or `text` for a text answer) and `reason: value`
(or `attribution`, see below), so a revision prompt can name what to fix:

```yaml
- id: revise
  type: llm
  prompt_template:
    - role: user
      text: "These numbers are not in the facts: {{#write.unsupported#}}. Correct them."
```

`on_fail: output` changes nothing in the answer, which then streams as usual.
`on_fail: fallback` (text answers) sends the `fallback` instead of an answer
with an unsupported number, with the answer in `draft`.
`on_fail: error` fails the node with the unsupported numbers in the error
message (kind `ungrounded`). A node `retry` asks the model again, and
`on_error: { strategy: fail-branch }` sends the run down another branch.

#### Cited figures (`cite`)

With `cite`, the model names the fact behind each figure and the check follows the citation
instead of searching all the facts. A sentence may state a figure only if a fact it cites holds
it (`facts` is the `facts` output of a [`fact-set`](#fact-set) node):

```yaml
grounding:
  check: numbers
  numbers: { ratios_as_percent: true }
  cite: { facts: [facts, facts], allow: ["2026"] }   # allow: figures that need no source (a year)
  on_fail: output                                    # or error, to stop the run
```

The prompt asks for `[[id]]` after each figure (`{{#facts.listing#}}` lists the ids). Each
unsupported figure is reported in `unsupported` with `reason`:

- `unsourced`: the sentence cites no fact;
- `mismatch`: the sentence cites facts, none of which holds the figure (an invented number);
- `unknown_fact`: the marker names no fact of the list.

Each item also has a `message` for a reader or for `revise`. Extra outputs: `cited` (the ids
cited), `sources` (one line per cited fact with its value and where it came from, to print under
the report) and `text` without the markers (`draft` keeps them). With structured output the
markers are removed from every text field of `structured_output` (and from `text`), and `draft` keeps
the answer as the model wrote it. `on_fail: error` fails the node (kind `ungrounded`) with the findings.
`cite` needs the `provenance` feature (the default CLI has it) and goes with `check: numbers`.

#### Grounded attribution (`attribution`)

A true number can still stand next to the wrong entity: "Garden Tools took 31%
of revenue" when 31% is the share of Electronics. With `attribution`, the
numbers check also groups the facts by entity (a store, a product category, a
campaign) and asks that every figure stands next to an entity whose facts hold
it:

```yaml
grounding:
  facts: [[figures, json]]
  check: numbers
  numbers: { tolerance: rounding, ratios_as_percent: true }
  attribution:
    entities:
      - [prep, categories]                          # records labelled `entity`
      - { from: [figures, json, stores], label: name }   # records labelled by another field
    groups: [all categories, the shop]              # group words that name no entity
    scopes:                                         # the entity of a field that names none
      "stores[*].note": "{{#prep.top_store#}}"      # or a selector: scopes: [prep, scopes]
    link_words: [in, for, di, pada, untuk]          # default, [] turns it off
    skip: { integers_up_to: 10, entity_numbers: true }   # defaults
  on_fail: output
```

Entities are values of the run, in one of two shapes:

```json
[
  { "entity": "Electronics", "aliases": ["gadgets"], "revenue": 48200, "share": 0.3125 },
  { "entity": "Garden Tools", "revenue": 21900, "share": 0.1419 },
  { "entity": "All categories", "group": true, "revenue": 154250 }
]
```

or an object of facts per label, `{"Electronics": {"revenue": 48200},
"Garden Tools": {"revenue": 21900}}`. Every number of a record (other than the
label, `aliases` and `group`) is a fact of its entity, its strings are read as
texts, and records with the same label make one entity, so rows such as
`{"entity": "North", "metric": "visits", "value": 830}` work too. A record
without a label names nothing. The entities are facts of the numbers check as
well, so they need not be listed in `facts` again. A value that is not one of
these shapes fails the node (kind `grounding`), and a missing one is skipped.

How a figure is read:

- **Names**: the text names an entity by its label or an alias, as whole
  words, in any case, with any run of spaces between the words. The longest
  label wins ("Garden Tools" before "Garden"), and the digits of a label
  ("Store 12") are not figures.
- **Given to**: a figure belongs, in the text, to the entity named closest
  before it in its clause. When none is, a figure that opens its clause
  belongs to the first entity named after it in the clause, and any other
  figure to the entity named closest before it in its sentence, else the
  first one after it, else the entity of its field (`scopes`). Clauses end at
  a comma or semicolon followed by a space, a bracket, a dash between spaces
  and words such as "while", "whereas", "but", "sedangkan", "sementara", "namun", "versus", but not
  inside a label ("Buy One, Get One"). "31% of revenue came from gadgets, 14%
  from garden" gives 14% to garden, and "Toys, which took 15,350 with 3 new
  buyers" gives 15,350 to Toys. The search ahead stops at a joining word:
  "Revenue rose 31%, while Toys fell" gives 31% to no entity.
- **Linking words**: a figure followed by up to four words and a word of
  `link_words` right before an entity is given to that entity, whatever is
  named before it: "FL Indonesia had 16 posts and 938 followers in FL
  Philippines" gives 938 to FL Philippines. The default words are `in`, `for`,
  `di`, `pada`, `untuk`; `link_words: []` turns the rule off. Words between
  the figure and the linking word must hold no figure.
- **Names with numbers**: a number that is part of an entity's name is no
  figure. For the entity "Store 12 Downtown", "Store 12" in a text is the
  name (the whole label is never a figure either). `skip.entity_numbers:
  false` judges them again.
- **Lists**: entities named one after the other in a clause, with no figure
  between them, share the figures that follow ("Electronics and Toys followed
  at 31% and 10%"): each figure may belong to any of them. "Electronics at 10%
  and Toys at 31%" is no list, so each figure goes to the entity before it.
- **Groups**: a group (`group: true`, or a word in `groups`) names no entity of
  its own. A figure next to a group belongs to the entity the sentence names,
  else to the scope when the scope holds it. A group with no facts allows any
  figure, and a group with facts (the total of all categories) must hold it.
- **Misattributed**: a figure that some entities hold and the entity it is
  given to does not. A figure no entity holds is left to the value check, a
  figure given to no entity is not judged, and so are counts written with
  digits up to `skip.integers_up_to` ("3 stores") and years from 1900 to
  2100. Figures compare as in the numbers check (rounding, ratios as percent,
  notations).
- **Scopes**: a key is a field path, `[*]` stands for any index, and a key
  also covers the fields inside it (`highlights` covers `highlights[2]`). The
  longest key wins. A value is an entity label (a template), and a label no
  entity has holds nothing, so every figure an entity holds is then
  misattributed. `scopes` may also be a selector of such an object, computed
  by an earlier node, where a `null` label means no scope.

Each misattributed figure is one item of `unsupported`, with `reason:
attribution`, the label of the entity the text gives it to (`named`) and the
labels of the entities that hold it (`owners`):

```json
{ "field": "highlights[1]", "number": "48,200", "sentence": "Toys reached 48,200 in revenue.",
  "reason": "attribution", "named": "Toys", "owners": ["Electronics"] }
```

`attribution` is in the default CLI and in builds of `graphrt-llm` with the
`grounding-attribution` feature (on by default). The small agent builds leave
it out and refuse a workflow that sets it.

The check is lexical: it does not judge metrics (Toys' order count written as
its revenue passes), and a sentence that names two entities around one figure
may give it to the wrong one. It is made to keep true reports out of
`unsupported`, so it judges only what the text and the facts tie together.

#### Revised answers (`revise`)

A draft that breaks a rule can be fixed by the model that wrote it. With
`revise`, the node checks its answer and, while it has issues, sends it back in
the same conversation with the issues listed, up to `max_rounds` more times:

```yaml
- id: write
  type: llm
  prompt_template:
    - { role: system, file: ../prompts/report-rules.md }
    - { role: user, text: "Facts: {{#figures.json#}}" }
  structured_output_enabled: true
  structured_output: { schema: { type: object } }
  grounding: { facts: [[figures, json]], check: numbers, on_fail: output }
  revise:
    max_rounds: 2                          # default 1, at most 5
    checks:                                # the rules of the text-check node
      forbid: [{ text: ";", message: "split the sentence with a full stop" }]
      require: [prep, key_figures]
      paragraphs: { highlights: 2 }
    message: { file: ../prompts/revise.md }  # or { text: ... }, a default is built in
```

The issues of an answer are the `unsupported` items of a `check: numbers`
grounding (values and attribution), an answer that is not JSON of the schema,
and the issues of `checks`, which take the rules of
[`text-check`](#text-check) (`forbid`, `require`, `paragraphs`, `ignore`,
inline or from a selector). A revision sends the answer as the model's turn and
a user message: `message` (a template, its `file` read like a prompt file)
followed by the issues, one per line, as in the `notes` of `text-check`.

The last answer is the node's answer: `grounding` reports on it as usual
(`on_fail: error` fails the node only when the last answer still has
unsupported numbers), and nothing is streamed. Outputs with `revise`:
`revisions` (how many times the model was asked again) and `issues`
(`[{field, rule, message, found?}]`, what the last answer still has). `usage`
counts every call. A revision is sent as the conversation stands: the
`context_window` guard trims the first call only. `revise` goes with no
`grounding` or a `check: numbers` one.
It is in the default CLI and in builds of `graphrt-llm` with the `revise`
feature. The small agent builds leave it out, and a document that sets it there is told `revise` is an unknown field.

### `agent`

```yaml
model: { provider: anthropic, name: claude-haiku-4-5 }
instruction: "You are a support agent for {{#env.COMPANY#}}."
query: "{{#sys.query#}}"
tools: [crm/*, mcp:github/create_issue]   # or [{provider, name}]
max_iterations: 10
max_tool_calls_per_turn: 8
max_tool_calls: 24        # optional: tool calls in one run of the step, over all its turns
budget: { max_total_tokens: 60000, max_cost_micros: 200000 }   # optional: this step's own limit
parallel_tool_calls: true
require_approval: [mcp:github/create_issue]   # or ["*"]
auto_approve: [telegram/send_message]   # optional: send or pay tools that run without a person
ask_before_effects: [write]   # optional: tools that change data wait too (send and pay always do)
memory: { window: { enabled: true, size: 20 } }
keep_tool_images: 3   # optional (default 3): images of only the last 3 image-bearing tool results; null keeps all
stream_tool_turns: true   # optional (default true): stream every turn's text per token; false buffers turns that may call tools
tool_context:         # optional: per-run values sent to a provider's tools outside the arguments
  crm: { user_jwt: "{{#start.user_jwt#}}" }
skills: [refund-policy]   # optional: installed skills the agent loads on demand
learning:                 # optional: read approved lessons into the system prompt
  agent: support-bot
  user: "{{#sys.user_id#}}"
context_window: auto      # optional (default auto): see "Context window"
long_term_memory: auto    # optional: notes the agent saves and finds again in later runs
subagents:                # optional: workflows the model may start as tools (child runs)
  - { workflow: research, description: Researches one question and returns a cited answer. }
  - { workflow: write-report, description: Writes a report from notes., handoff: true }
max_parallel_subagents: 4   # optional (default 4)
max_subagent_calls: 16      # optional (default 16 per run of the node)
retry_safe_tools: [crm/search]   # optional: tools called again when an attempt was cut while they ran
```

Runs a tool-calling loop until the model answers without tools (the last
allowed iteration runs without tools: their definitions stay, for the tool
calls in the history, calls are forbidden, and a system message tells the
model to answer now from the tool results it has; a budget that affords only
an answer ends the same way). Tools in `require_approval` pause the run
(kind `tool_approval`); resume with `{"approved": true}` or
`{"approvals": {"<call id>": true}}`. So do tools whose provider declares a
`send` or `pay` effect (a plugin manifest's `effects`, see
[plugin-manifest.md](plugin-manifest.md#tools)), unless `auto_approve` names
them; the pause lists each waiting call's `effects`. A tool in both lists
waits. `ask_before_effects` adds effects that wait the same way: `[write]` makes
a tool that changes data (a record, a file, a setting) wait too; `send` and
`pay` wait whatever it lists. Tool results can include images, which
the model sees (see [tool-images.md](tool-images.md)). Outputs `text`,
`tool_calls`, `ui`, `files`, `iterations`, `usage`. `ui` lists the UI blocks (see
"UI blocks") found in the structured data of successful tool results; they are
never sent to the model, so a tool can return a short text for the model and a
chart or card for the person. `files` holds the files the tools returned, for
example what the agent wrote with the `files` tools (see
[files-and-images.md](files-and-images.md)); the model never sees them. The
`files` output exists in builds with native file tools (the `files` feature of
the CLI, `tool-files` of `graphrt-llm`).

Streams `text` (and `reasoning`) token by token on every turn, including turns
that may still call tools, so the answer reaches the client while it is
generated. Tool-call arguments are never streamed as text, and once a turn
starts a tool call the rest of its text is not streamed. Text a turn streams
before calling tools (a preamble such as "Let me look that up.") stays in the
answer: `text` is the preambles followed by the final answer, separated by a
blank line (streamed as its own `"\n\n"` chunk), so the streamed text always
equals the `text` output. Each tool-calling turn's full text is also reported
as an `agent_thought` progress event (`streamed: true` when part of it was
streamed). `stream_tool_turns: false` buffers tool-calling turns instead: only
the final answer is streamed (as one chunk unless it was the forced last turn)
and `text` is the final turn's text alone. See
[serving.md](serving.md#streaming-sse) for the SSE format.

`tool_context` passes per-run values, such as the end user's JWT, to the tools
of one provider without the model seeing them: they travel in the `context` of
each `tool.call`, never in the arguments, and are kept out of events, outputs,
snapshots and traces (any echo in a tool result is replaced with `******`).
Keys are tool providers that appear in `tools`; values map names to templates,
rendered with secrets in plaintext. Only plugins that request
`permissions.secrets` and are trusted (`--trust-plugin`) may receive it; any
other provider fails the node with `tool_context_denied`. See
[plugins.md](plugins.md#tool-call-context).

`skills` lists installed skills. The system prompt gets one line per
skill, the model loads a skill's instructions with the `load_skill` tool when a
task needs them, and tools the owner granted to a skill are offered only after
that skill was loaded. It needs a host with a skill store (the `skills` cargo
feature of the CLI). See [skills.md](skills.md).

`learning` adds the approved lessons of `agent`, and of `user` when
given, to the system prompt after the instruction. The node only reads lessons.
It needs a host with a lesson store (the `learning` cargo feature of the CLI).
See [learning.md](learning.md).

`long_term_memory` gives the agent the tools `memory/remember`,
`memory/recall` and `memory/forget` over notes kept per user, and with
`recall: auto` (the default) adds matching notes to the request when a run
starts, as data in the user message. `auto` is the same as
`{agent: <workflow name>, user: "{{#sys.user_id#}}", recall: auto, write:
guarded}`. `write: review` sends every note to review, `open` uses every note
at once except text that reads like an instruction, `off` only reads. Notes
built from tool results wait for review under `guarded`. A run without a user
only proposes notes for the agent as a whole. `graph: true` (or `graph:
{model: {provider, name}}`) also reads each saved note into a memory graph of
entities and relations with periods, which recall walks two hops wide. The
tools are ordinary tools, so
`require_approval: [memory/remember]` makes every write wait for a person. It
needs a host with a memory store (the `memory` cargo feature of the CLI, in
the default build). With tools that were called the node also outputs
`turn_digest` (see "Conversation history"). See [memory.md](memory.md).

The loop keeps a checkpoint per turn. When an attempt is cut (a retry after a
retryable error, a node timeout, a run preempted and resumed), the next attempt
goes on from the last turn: answered model turns are not asked or paid for
again, and recorded tool results are not run again. A call that was running
when the attempt was cut has an unknown outcome. It is called again only when
it is read only (the recall of the agent's own memory, the skill tools) or
listed in `retry_safe_tools`. A call that needs approval waits for it
again. Any other call is not repeated, and the model reads `interrupted: this
call was started and its outcome is unknown. It was not repeated.` Every call
also carries an idempotency key (`<run_id>:<exec_id>:<turn>:<call id>`), the same for
every attempt of that call, which plugins receive as `idempotency_key`.

`max_tool_calls` limits the tool calls of one run of the step, over all its turns
(`max_tool_calls_per_turn` limits one turn). Calls past it get an error result for the
model, and once it is reached the next turn answers without tools and the step ends with
`stopped_reason: max_tool_calls`.

`budget` is the step's own limit, next to the run's: `max_total_tokens` (billable input
and output tokens of the step's turns) and `max_cost_micros` (their cost at the providers
file's prices, and what priced tools cost), one or both. It is checked before every turn after the first: when what is
left does not afford another turn like the last one and the answer after it, the step makes
one last turn without tools and ends with `stopped_reason: budget`. That answer is kept, so
a step passes its own limit by at most one answer; the step never fails for its own
budget (the run's budget still stops the run). Under `max_cost_micros` a model without a
price ends the step that way after its first turn, since its cost is unknown. A resumed
step keeps what it spent and the tool calls it made.

Each model turn is charged to the run's token and cost budget
(`max_total_tokens`, `max_cost_micros` of the run, child runs included). When
what is left does not afford another tool turn and the answer after it, the
agent makes one last turn without tools and ends with `stopped_reason:
budget`, and that answer is kept even when it passes the limit by itself. When
nothing is left, the node fails with `limit_exceeded` and the run stops. The
`llm`, `question-classifier` and `parameter-extractor` nodes are charged each
model call with its cost too, a call whose answer then fails included. Under a
cost limit, a model without a price in the providers file is refused before it
is called (`price_missing`).

A budget is checked before every model call of these nodes, not only after
it. The call's input is estimated (about four characters a token, its tool
definitions included, 1 000 tokens an image, with a margin of a tenth and 8
tokens), and the call
asks for no more output than the tokens left and what the cost left buys at
the model's output price once the input is paid. That limit only lowers the
output limit of the node (`max_tokens`) or of the providers file
(`defaults.max_tokens`), never raises it. A call whose input alone leaves less
than 16 output tokens (128 when it offers tools to call, since providers
refuse a tool call cut short), or no more than its extended thinking budget
(`thinking.budget_tokens`), is not made: the node fails with `limit_exceeded`
and the run stops. An agent whose budget affords an answer but not a tool
call makes its last turn without tools instead, and ends with
`stopped_reason: budget`, as does an agent whose answer was cut at the
output the budget left. An `llm` node's answer cut that way carries a warning,
and a `question-classifier` or `parameter-extractor` answer cut that way
fails with `limit_exceeded` (a class or parameters cut short would be wrong).

Model calls at the same time (the items of a parallel `iteration`, parallel
branches, subagents called together) each hold what they may cost while they
run: the estimated input and the most output they may ask for (the node's
`max_tokens`, else the providers file's default, else 4 096 tokens), and at
least what the run's dearest call so far cost. A call that does not fit in
what the calls in flight leave waits for them to end, and is then fitted to
what is left (it is held back, not refused). The run's first call runs alone,
since its real cost (an image, a long prompt) is known only once it is charged;
the calls after it run in parallel while they fit. A call alone is never held
back, so a run with parallel calls passes its budget by at most one call, as a
sequential run does. A waiting call counts toward its node's `timeout_ms`.
The slim builds leave the hold out (cargo feature `parallel-budget`): there
each call is fitted to what is left when it starts, so calls at the same time
can pass the budget together, by up to what was left once for each further
call.

A run passes its budget by at most one call, and that call by at most:

- the error of the input estimate: text the estimate counts poorly (some
  languages and scripts), images (counted at 1 000 tokens each), a
  structured output schema;
- when more than 4 096 output tokens are left, the excess of one answer over
  what is left (the output is not limited then: many models refuse a
  `max_tokens` above their own limit).

Reasoning models count their reasoning in the output limit: a call limited to
a few hundred tokens may spend them all on reasoning and answer nothing.

Work the run does not price by the node's model (a context summary, a memory
graph extraction) is counted after it, as before.

`subagents` offers each listed workflow to the model as a tool named after
it (a name of letters, digits, `_` and `-`), with the workflow's start
variables as parameters, typed like the start node takes them (select
options, numbers, arrays). Secret and file variables are left out, and a
workflow that requires one cannot be listed. An argument the workflow does
not take is refused with an error result. The model decides which to call,
how often and how many in one turn (at most `max_parallel_subagents` run at
once, at most `max_subagent_calls` in a run of the node, further calls get an
error result). Each call runs the workflow as a child run of the same run, in
frame `<node>.<workflow>[<n>]`: it starts from its arguments and the `sys`
values `run_id`, `user_id` and `conversation_id`, sees nothing else of the
parent, and shares the run's step budget, deadline, depth limit (`max_depth`,
so a workflow that calls itself stops) and secrets. It sees its own `env`
(resolved against its own declarations, so a `secret` value is masked like
the run's) and uses the services its host gives its own workflow, so its
memory scope and skills are its own. The child's `end` outputs come back as
the tool result (a single `text`, `answer`, `result` or `output` as text,
else as JSON), with the run's secrets masked. A child without an answer is an
error result. A child that pauses (a tool that needs approval, a
`human-input` node) pauses the whole run with the child's frame qualified
keys, for example `lead.research[0]/assistant`, and resuming the run resumes
the child where it stopped. With `handoff: true` the child's answer is the
agent's answer (`stopped_reason: handoff`) and the loop ends. When two
handoff calls answer in one turn, the first call in the model's order wins.
Only workflows the host links can be listed: `graphrt serve` links the
workflows it serves and refuses to start when an agent lists one it does not
serve, `graphrt run` reads the files of the listed names from the workflow's
folder, and `graphrt run --workflows DIR` links the workflow files of a
directory (not the snapshots next to them). Cargo feature `subagents`, in the
default build.

### `question-classifier` (branch)

```yaml
model: { provider: openai, name: gpt-6-luna }
query_variable_selector: [sys, query]
classes:
  - { id: billing, name: Billing questions }
  - { id: tech, name: Technical problems }
instruction: "Classify support messages."
fallback_class: tech           # optional; otherwise an unknown answer fails the node
```

Selects the class id as the branch handle. Outputs `class_id`, `class_name`, `usage`.

### `parameter-extractor`

```yaml
model: { provider: openai, name: gpt-6-luna, completion_params: { reasoning_effort: none } }
query: [sys, query]
parameters:
  - { name: city, type: string, description: Destination city, required: true }
  - { name: nights, type: number }
  - { name: class, type: select, options: [economy, business] }
reasoning_mode: function_call  # the default, `prompt` for Claude Opus and Sonnet 5.5 and later (see below)
```

Outputs each parameter plus `__is_success` and `__reason`.

`function_call` makes the model call one named tool. Claude Opus 5.5 and 5.6,
Sonnet 5.5 and 5.6, Fable 5.1 and 5.2 and Mythos 5.1 and 5.2 refuse a forced
tool call, so the node fails with `model_bad_request`. Set
`reasoning_mode: prompt` for these models, also when one of them is only a
fallback. Claude Haiku 4.5 and 5.5 take both modes, but `function_call` fails
together with `thinking: { type: enabled }`.
OpenAI models that reason by default (such as gpt-6-luna) and the DeepSeek
models take `function_call` only with `reasoning_effort: none`, as in the
sample, see [providers](providers.md#tools-and-reasoning-on-openai-models).
Without it use `reasoning_mode: prompt`.

### `http-request`

```yaml
method: post
url: "https://api.example.com/items/{{#start.id#}}"
headers: "Accept: application/json\nX-Trace: {{#sys.run_id#}}"   # or [{key, value}] or a map
params: [{ key: verbose, value: "true" }]
authorization:
  type: api-key                  # no-auth | api-key
  config: { type: bearer, api_key: "{{#env.API_TOKEN#}}" }   # bearer | basic | custom (+ header)
body:
  type: json                     # none | json | raw-text | form-data | x-www-form-urlencoded | binary
  data: '{"name": "{{#start.name#}}", "tags": {{#start.tags#}}}'
timeout: { connect: 5, read: 30, write: 30 }   # seconds
fail_on_error_status: true       # non-2xx fails the node (5xx / 429 are retryable)
max_response_bytes: 10485760
retry_non_idempotent: false
idempotency_key: true            # Idempotency-Key on POST / PUT / PATCH / DELETE
```

JSON bodies insert values JSON-escaped (inside strings) or as typed JSON
(outside strings); invalid JSON fails the node. Outputs `status_code`, `body`,
`text`, `headers`, `json` (for JSON responses) and `files` (small binary
responses). `text` is the readable text of an HTML page (markup, scripts and
styles removed) and the body for other text responses: hand it to a model step
instead of raw HTML. A request without a `User-Agent` header is sent as
`graphrt/<version>`.

A node can run more than once: after a retry, and after a run that was
preempted (a shutdown drain, a lost gateway stream) resumes, when the node
that was in flight runs again. Execution is **at-least-once per node**. So
that the receiving service can apply a side effect once, POST, PUT, PATCH and
DELETE requests carry `Idempotency-Key: <run_id>:<exec_id>`: the same value
for every attempt of this node execution, including its re-execution after a
resume, and a different one for any other execution (another run, another loop
iteration). A header named `Idempotency-Key` in `headers` replaces it;
`idempotency_key: false` turns it off. Plugins receive the same key as
`idempotency_key` in `node.run` (see [plugins.md](plugins.md#noderun)).

### `code`

```yaml
code_language: javascript       # or python3 (see below)
code: |
  function main({ a, b }) {
    return { sum: a + b };
  }
variables:
  - { variable: a, value_selector: [start, a] }
  - { variable: b, value_selector: [start, b] }
outputs:
  sum: { type: number }
limits: { memory_bytes: 67108864, time_ms: 10000 }
```

`main` may be async. No filesystem, network, timers or modules. Declared
outputs are type-checked.

`python3` code defines `def main(**inputs)` returning a `dict`. It needs a
sandbox service registered by the host (`Arc<dyn RemoteSandbox>`): either a
remote sandbox (feature `remote`, `HttpSandbox`) or, for trusted workflows only,
the local subprocess runner (feature `python`, `SubprocessPython`; the CLI flag
`--allow-python-subprocess`). The subprocess runner isolates the interpreter
(`-I -S`, empty environment, temporary working directory) and applies CPU,
memory and file-size limits plus a timeout, but it is **not a security
sandbox**: the code runs with the host user's privileges.

```yaml
code_language: python3
code: |
  def main(items):
      return {"total": sum(i["qty"] for i in items)}
variables: [{ variable: items, value_selector: [start, items] }]
outputs: { total: { type: number } }
```

#### Code from a file

Longer logic can live in its own `.js` or `.py` file, with editor support, a
linter and unit tests of its own, instead of a YAML string:

```yaml
- id: merge
  type: code
  code_language: javascript
  code: { file: ../scripts/merge.js }   # relative to the workflow file
  variables: [{ variable: rows, value_selector: [fetch, json] }]
```

The file is read when the workflow is loaded (`graphrt run`, `validate`,
`serve`, `eval`, `inspect`), and its text is the node's `code`. A missing or
empty file is reported like any other error of the document, at the node's
`code`. The source becomes part of the loaded document: the fingerprint of a
paused run covers it, so a run is not resumed against a changed file, and
`graphrt bundle build` and `graphrt deploy` put the source in what they ship. A document handed over
as text (an HTTP API, an embedder) has no folder to read from, so a `file`
there is an error. `code_language` is not taken from the file's extension:
set `python3` for a `.py` file.

### `knowledge-index`

Adds, replaces or removes documents of a dataset of the knowledge base the
host serves (`--knowledge`), the same one `knowledge-retrieval` searches. A
document is chunked and embedded with the dataset's settings, so a document
written by a run is searchable by the next step and the next run.

```yaml
- id: save
  type: knowledge-index
  dataset_id: wardrobe
  operation: upsert              # default; or delete
  document:
    document_id: "{{#start.item_id#}}"
    title: "{{#tag.structured_output.name#}}"
    text: "{{#describe.text#}}"
    metadata: { category: "{{#tag.structured_output.category#}}", color: red }
```

| Field | Default | Meaning |
| --- | --- | --- |
| `dataset_id` | | A store-backed dataset of the knowledge config. |
| `operation` | `upsert` | `upsert` adds a document or replaces the one with the same id. `delete` removes it. |
| `document` | | One document. `document_id`, `text` and `title` are templates. `metadata` is an object whose string values are templates (one placeholder keeps the value's type), or a template of an object. `text` is required for `upsert`. |
| `documents_selector` | | Instead of `document`: a variable holding an object or an array of `{document_id, text, title?, metadata?}` objects (other fields are refused). For `delete`, document ids alone also do. |
| `max_documents` | `100` | Most documents one execution writes (1 to 1000). |
| `max_text_chars` | `100000` | Longest text of one document, in characters (1 to 1000000). |

Outputs `stored` (chunks embedded and stored), `skipped` (chunks already
stored with the same text, not embedded again), `removed` (chunks of the older
version, or of the deleted documents) and `document_ids`.

What embedding costs is charged to the run's cost budget, as for model calls
(see [What embedding costs](#what-embedding-costs) below).

Every document is checked before the first write, so a batch with one bad
document writes nothing: an id of 1 to 256 characters without control
characters, no id twice, a text that is not blank, a title of at most 1000
characters, metadata of at most 16 KiB and without the keys the knowledge base
sets on chunks (`chunk_index`, `char_start`, `char_end`, `heading`, `page`,
`pages`, `parent_index`, `_disabled`). Secrets and files are refused anywhere
in a document. Unchanged text is never embedded again, so retrying a failed
run (or running it twice) costs nothing extra. Writes of this node run one at
a time per knowledge base.

#### What embedding costs

`knowledge-index` and `knowledge-retrieval` price their embedding calls with
the `input_per_million` price of the embedding model in the providers file,
under the embedder's name in the knowledge config, or under its `provider`
when it names one:

```yaml
# knowledge.yaml
embedders:
  gemini:
    type: openai
    base_url: https://generativelanguage.googleapis.com/v1beta/openai
    model: gemini-embedding-001
    api_key_env: GEMINI_API_KEY
    provider: gemini                 # optional, default the embedder's name
```

```yaml
# providers file
prices:
  gemini:
    gemini-embedding-001: { input_per_million: 0.15 }
```

The tokens are the ones the API reports (OpenAI does), else four characters
a token (Gemini's OpenAI compatible endpoint reports none). The cost is the
node's `usage.cost_micros`, part of the run's, and the tokens are its
`embedding_tokens` metadata. Under a cost budget, each call is checked before
it is made: a call the run cannot afford stops the run with `limit_exceeded`
(what was embedded before is counted), and an embedder without a price fails
the node with `price_missing`, because its cost could not be counted. The
in-process embedders (`local`, `hash`) cost nothing and need no price. A
local `openai` compatible server (Ollama) needs a price of `0` under a cost
budget.

#### Datasets per user (`scope: user`)

A dataset declared with `scope: user` in the knowledge config keeps every
user's documents apart, like `--workspace-per-user` does for files:

```yaml
datasets:
  - { id: wardrobe, store: local, embedder: gemini, scope: user }   # one partition per user
  - { id: catalog, store: local, embedder: gemini }                 # shared (the default)
```

- `knowledge-index` writes to, and deletes from, the partition of the run's
  user. Two users may use the same document id without touching each other's
  document.
- `knowledge-retrieval` returns, and `knowledge-list` lists, only the run's
  user's documents of a `user` dataset. No metadata filter is needed, and one in the node still applies on
  top. Hits name the dataset (`wardrobe`), as for any dataset.
- The user is `sys.user_id` with its source (`sys.user_source`): the verified
  subject of a token (`--verify-jwt`), an id the API key holder named in
  `sys`, or a channel customer. The same id from two sources is two users, as
  in [memory](memory.md).
- A run without `sys.user_id` that reads or writes a `user` dataset fails
  with `invalid_input`, so a workflow cannot read everyone's documents by
  accident. A `shared` dataset in the same node is read as before.
- `scope: user` needs a store-backed dataset (not a `retriever`), and its id
  cannot contain `|`.
- Documents written before a dataset became `scope: user` belong to no user,
  and no search returns them. Write them again for each user.

The management API (`/v1/knowledge`) does not list or change the documents of
a `user` dataset (409). `POST /v1/knowledge/retrieve` searches them for the
`user` named in the body (see [serving](serving.md#knowledge-base-api)).

### `knowledge-list`

Lists the documents of a knowledge dataset page by page, or reads one
document by id, without a search query: a user's wardrobe, a catalog page of
one category, the notes to show in an app.

```yaml
- id: wardrobe
  type: knowledge-list
  dataset_id: wardrobe
  limit: 20                        # or a template, e.g. "{{#start.limit#}}"
  after: "{{#start.cursor#}}"      # `next` of the previous page, empty for the first
  metadata_filtering_conditions:
    logical_operator: and
    conditions:
      - { name: category, comparison_operator: is, value: "{{#start.category#}}" }

- id: item
  type: knowledge-list
  dataset_id: wardrobe
  document_id: "{{#start.item_id#}}"   # one document instead of a page
```

| Field | Default | Meaning |
| --- | --- | --- |
| `dataset_id` | | A store-backed dataset of the knowledge config (a store that can list documents: `memory` or `sqlite`). |
| `limit` | `20` | Documents per page, 1 to 100. A number, or a template that renders one (empty means the default). |
| `after` | | Cursor, a template: the `next` output of the previous page. Empty starts at the first document. |
| `document_id` | | Read this one document (a template) instead of a page. Not together with `limit` and `after`. |
| `metadata_filtering_conditions` | | Only documents whose metadata matches, with the conditions and operators of `knowledge-retrieval`. String values are templates. |
| `include_text` | `true` | Put each document's text back together from its chunks. `false` lists ids, titles and metadata only. |
| `max_text_chars` | `20000` | Longest text of one document in the output (1 to 1000000). A longer text is cut and the document gets `truncated: true`. |

Outputs:

- `documents`: the page, in document id order, as `{document_id, title, text,
  metadata}` objects. Metadata is the document's own (`knowledge-index`
  `metadata`), without the keys the knowledge base sets on chunks.
- `next`: the cursor of the next page, or `null` when nothing follows. Pass
  it back as `after`.
- `document`: with `document_id`, the document, or `null` when it does not
  exist (or the filter does not match). `documents` then holds it alone.

A `scope: user` dataset lists the run's user's documents only (see below),
and a run without `sys.user_id` fails with `invalid_input`. A shared dataset
is listed for every run. Disabled documents are left out. The text comes back
from the stored chunks: the overlap between chunks is removed, and the
whitespace cut between two chunks becomes one space or a blank line. A filter
is applied while the node reads the dataset, so one execution reads at most
2000 documents: a page with few matches in a large dataset can end early with
a `next` that continues the scan. The node embeds nothing and costs nothing.

## Model providers

Model-backed nodes name a provider (`model.provider`) and a model
(`model.name`). Hosts register providers in a `ModelRegistry`: from the
environment (`ModelRegistry::from_env`) and/or a providers file
(`ProvidersConfig` + `ModelRegistry::from_config`; see `docs/cli.md` for the
format). Provider aliases and model-name aliases let a workflow written for one
provider run on another without editing it.

### Fallback models (`model.fallbacks`)

Any model node (`llm`, `agent`, `question-classifier`,
`parameter-extractor`) may list models tried in order when its provider is
down:

```yaml
model:
  provider: openai
  name: gpt-6-luna
  completion_params: { reasoning_effort: none }   # gpt-6-luna takes tools only without reasoning
  fallbacks:
    - { provider: azure-openai, name: gpt-5.4-mini-prod }   # deployment name
    - { provider: anthropic, name: claude-haiku-4-5 }
```

`reasoning_effort: none` is needed in steps with tools (`agent`, and
`parameter-extractor` in its default mode), see
[providers](providers.md#tools-and-reasoning-on-openai-models).

- A call moves on to the next model on a server error (5xx), a network error
  (connection refused, TLS, a stream cut before its first token), or when the
  provider sends no response within 30 s. A rate limit (429) moves on only on
  the node's last attempt, after its `retry` attempts. Authentication errors,
  invalid requests, context length and content filtering never move on: the
  node fails with that error, naming the model (`openai/gpt-6-luna: ...`).
- Once a model streamed its first token the call stays with it: an error after
  that is the node's error, so nothing is answered twice.
- Circuit breaker: after 3 such failures in a row a provider is skipped for
  30 s (per process), then tried again. The last model is always tried.
- Fallbacks get the same request (messages, tools, structured output,
  `completion_params`). The call is charged at the price of the model that
  answered; under a cost budget the output limit is fitted to the dearest of
  the models, and a fallback without a price is left out.
- `temperature`, `top_p`, `max_tokens` and `stop` reach every fallback under
  its provider's own names, also when the fallback's model refuses them (see
  the next point). Other `completion_params` belong to one API: a
  fallback of another API (OpenAI -> Bedrock, Gemini or Anthropic, for
  example) gets only those it has an equivalent for (`seed` for Gemini,
  `top_k` as Gemini `topK`, `top_k` and `thinking` for Claude on Bedrock) and
  the step's `warnings` name the ones it was not sent, such as
  `presence_penalty`, `frequency_penalty` or `logit_bias`. `effort` reaches
  OpenAI and Anthropic fallbacks; Gemini and Bedrock fallbacks get the request
  without it and a warning. The primary model
  and fallbacks of the same API (OpenAI -> Azure OpenAI) get them all.
- A Claude step with tools can fall back to gpt-5.4 or gpt-5.4-mini only when
  it sets no `effort`, because OpenAI refuses tools together with it. It
  cannot fall back to gpt-6-luna or gpt-6-sol: they need
  `reasoning_effort: none`, which is not sent to a fallback of another API.
- Claude 4.7 and later (Opus 4.7 and 4.8 and every Claude 5 model, such as
  `claude-sonnet-5-5` and `claude-haiku-5-5`, on the Anthropic API and
  Bedrock) refuse `temperature`, `top_p` and `top_k`, also a `top_p` of 1.
  graphrt sends them on (only a `top_p` set next to a `temperature` is left
  out), so the call fails with `model_bad_request` and does not move on to a
  fallback. For these models
  leave the three out of `completion_params`, also when the model is only a
  fallback of the node, and out of the provider's `defaults` in the providers
  file. Steer the answer in the prompt instead.
- Claude 4.1 to 4.6 take `temperature` or `top_p`, not both. With both set,
  they get the temperature only and the step's `warnings` name `top_p`, as
  the primary model and as a fallback. With `thinking` on, Claude Opus and Haiku
  4.5 and Opus and Sonnet 4.6 limit them further, see
  [providers](providers.md#anthropic).
- `model_failover` progress names the model that answered and why each one
  before it was left (`{provider, model, failed: [{provider, model, reason}]}`),
  or the fallbacks that could not be used (`{skipped: [...]}`, e.g. a
  provider without its key). Reasons are the providers' error texts, without
  credentials.
- Deployed (`graphrt serve`), every fallback provider needs its own key in the
  environment (`graphrt deploy capabilities` lists the variables under
  `model_providers`, and `model_fallbacks: true`).

## Node catalog

Every node kind publishes a descriptor (title, category, outputs, branch
handles, config JSON Schema). Run `graphrt nodes --kind <kind> --json` or
`GET /v1/nodes` to read them, or `Registry::descriptors()` when embedding.
Descriptors list the handles a node selects itself; the `fail-branch` handle
comes from the node policy (`on_error: {strategy: fail-branch}`), is available
on every node kind and is therefore not listed.

## Editor setup

The schema gives completion, hover docs and inline errors for every node kind
and config field.

**VS Code** with the [YAML extension](https://marketplace.visualstudio.com/items?itemName=redhat.vscode-yaml)
(Red Hat): put this line at the top of a workflow file:

```yaml
# yaml-language-server: $schema=https://raw.githubusercontent.com/Graphrt/graphrt/main/schema/workflow-v1.schema.json
```

or map files to the schema in `.vscode/settings.json`:

```json
{
  "yaml.schemas": {
    "https://raw.githubusercontent.com/Graphrt/graphrt/main/schema/workflow-v1.schema.json": ["workflows/**/*.yaml"]
  },
  "json.schemas": [
    { "fileMatch": ["workflows/**/*.json"], "url": "https://raw.githubusercontent.com/Graphrt/graphrt/main/schema/workflow-v1.schema.json" }
  ]
}
```

**JetBrains IDEs** (IntelliJ IDEA, PyCharm, RustRover, ...): the
`# yaml-language-server: $schema=...` comment is honoured as well. To map a
directory instead, open *Settings → Languages & Frameworks → Schemas and DTDs
→ JSON Schema Mappings*, add a mapping with the schema URL above (or a local
file), *Schema version: JSON Schema version 2020-12*, and add your workflow
files or a glob such as `workflows/*.yaml`.

**Plugins.** The published schema covers the built-in node kinds of the
default build. For plugin node kinds, generate a schema for your setup and
point the editor at the file:

```sh
graphrt schema --plugins ./plugins > .graphrt/workflow.schema.json
```

`graphrt validate` performs the same checks and more (node ids in edges and
selectors, handles, required inputs), so run it in CI even with editor
support.

## Stability

Format version 1 is frozen. Within v1:

**Frozen** (a v1 document that is valid today stays valid and means the same
thing in every later release that reads v1):

- the document structure: `version`, `name`, `description`, `env`,
  `conversation`, `graph.nodes`, `graph.edges`;
- the common node fields `id`, `type`, `title`, `parent`, `retry`,
  `timeout_ms`, `on_error` and their semantics, edge fields `id`, `source`,
  `target`, `handle`, and the `source` / `fail-branch` handles;
- selector and template syntax (`[node, output, ...]`, `"node.output"`,
  `{{#node.output#}}`), the `sys`, `env` and `conversation` namespaces, value
  type names;
- built-in node types, their config fields and output names as documented on
  this page; deprecated spellings keep working within v1;
- the `x-` extension prefix and the reserved names.

**May still change** within v1, without a new format version:

- additions: new optional fields, new node types, new outputs, new enum values
  (comparison operators, body types...), new `sys` variables. Old documents
  stay valid; a document using an addition needs a graphrt that knows it;
- error messages, diagnostic codes' wording and the set of warnings;
- the behaviour of documents that are invalid today (they may become valid
  through additions, never the other way round);
- the import layout, which follows the tools it imports from;
- plugin node configs, which are owned by their plugins.

Removing or renaming a field, changing what a field means, or making a valid
document invalid needs format version `"2"`; graphrt will then keep reading v1
documents for at least one minor release.

## UI blocks

Any node output or tool result can carry rich visual output for a host to
render: an object whose `"$ui"` key names its kind.

```json
{"$ui": "chart", "version": 1, "type": "bar", "title": "Sales by month",
 "x": {"values": ["Jan", "Feb", "Mar"]},
 "series": [{"name": "2026", "values": [120, 150, 90]}]}
```

The engine passes blocks through as ordinary values;
`graphrt_core::ui::collect_ui_blocks` finds them in an output (the value
itself, or up to three levels down in arrays and objects). Kinds, JSON Schemas
and validation (`adaptive_card`, `chart`, `table`, `stats`, `diagram`) are in the
`graphrt-ui` crate: hosts validate every block there before rendering it and
show nothing for blocks that fail. Blocks reach the host as node outputs, the
`agent` node's `ui` output, and the `human-input` node's `card`. A host that
cannot draw blocks (a WhatsApp or SMS channel) sends
`graphrt_ui::fallback::to_text` instead: text, with a card's submit buttons as
numbered choices.

