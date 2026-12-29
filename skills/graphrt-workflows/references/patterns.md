# Workflow patterns

Each example is a whole workflow that `graphrt validate` accepts. Copy the
part you need. Model nodes name `openai/gpt-5.4-mini` as a placeholder: use
the provider and model the project already uses, or ask.

## Route by a value (`if-else`)

<!-- check: workflow route.yaml -->
```yaml
version: "1"
name: route
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: subject, type: text-input, required: true }
        - { variable: priority, type: number, required: true }
    - id: route
      type: if-else
      cases:
        - case_id: urgent
          logical_operator: and
          conditions:
            - { variable_selector: [start, priority], comparison_operator: ">=", value: "8" }
    - id: page
      type: template-transform
      template: "Paging on call: {{ subject }}"
      variables: [{ variable: subject, value_selector: [start, subject] }]
    - id: queue
      type: template-transform
      template: "Queued: {{ subject }}"
      variables: [{ variable: subject, value_selector: [start, subject] }]
    - id: merge
      type: variable-aggregator
      variables: [[page, output], [queue, output]]
    - id: answer
      type: answer
      answer: "{{#merge.output#}}"
  edges:
    - { source: start, target: route }
    - { source: route, target: page, handle: urgent }
    - { source: route, target: queue, handle: "false" }
    - { source: page, target: merge }
    - { source: queue, target: merge }
    - { source: merge, target: answer }
```

<!-- check: sh -->
```sh
graphrt run route.yaml --input subject="Server down" --input priority:=9
# => Paging on call: Server down
```

Operators: `contains`, `not contains`, `start with`, `end with`, `is`,
`is not`, `empty`, `not empty`, `in`, `not in`, `all of`, `=`, `!=`, `>`,
`<`, `>=`, `<=` (or `≠`, `≥`, `≤`), `null`, `not null`, `exists`,
`not exists`. A missing variable counts as null.

## Route by meaning (`question-classifier`)

<!-- check: workflow triage.yaml -->
```yaml
version: "1"
name: triage
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: message, type: paragraph, required: true }
    - id: classify
      type: question-classifier
      model: { provider: openai, name: gpt-5.4-mini }
      query_variable_selector: [start, message]
      classes:
        - { id: billing, name: Billing questions }
        - { id: tech, name: Technical problems }
      fallback_class: tech
    - { id: to_billing, type: answer, answer: "Sent to billing." }
    - { id: to_tech, type: answer, answer: "Sent to support." }
  edges:
    - { source: start, target: classify }
    - { source: classify, target: to_billing, handle: billing }
    - { source: classify, target: to_tech, handle: tech }
```

## Extract fields from text

`parameter-extractor` gives one output per parameter. An `llm` node with
`structured_output_enabled` gives one `structured_output` object.

<!-- check: workflow extract.yaml -->
```yaml
version: "1"
name: extract
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: email, type: paragraph, required: true }
    - id: fields
      type: llm
      model:
        provider: openai
        name: gpt-5.4-mini
        completion_params: { temperature: 0 }
      prompt_template:
        - { role: system, text: "Extract the order number and the issue from the email." }
        - { role: user, text: "{{#start.email#}}" }
      structured_output_enabled: true
      structured_output:
        schema:
          type: object
          properties:
            order_id: { type: string }
            issue: { type: string, enum: [late, damaged, wrong_item, other] }
          required: [order_id, issue]
    - id: end
      type: end
      outputs:
        - { variable: order_id, value_selector: [fields, structured_output, order_id] }
        - { variable: issue, value_selector: [fields, structured_output, issue] }
  edges:
    - { source: start, target: fields }
    - { source: fields, target: end }
```

## Process a list (`iteration`)

<!-- check: workflow batch.yaml -->
```yaml
version: "1"
name: batch
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: names, type: "array[string]", required: true }
    - id: each
      type: iteration
      iterator_selector: [start, names]
      output_selector: [line, output]
      is_parallel: true
      parallel_nums: 4
    - { id: each_start, type: iteration-start, parent: each }
    - id: line
      type: template-transform
      parent: each
      template: "{{ index }}: {{ name | upper }}"
      variables:
        - { variable: name, value_selector: [each, item] }
        - { variable: index, value_selector: [each, index] }
    - id: end
      type: end
      outputs:
        - { variable: lines, value_selector: [each, output] }
  edges:
    - { source: start, target: each }
    - { source: each_start, target: line }
    - { source: each, target: end }
```

<!-- check: sh -->
```sh
graphrt run batch.yaml --input 'names:=["ada","linus"]'
# => 1: LINUS
```

The body reads `[each, item]` and `[each, index]`. The container's `output`
holds one result per item, in input order. Edges inside the body never cross
the container boundary: the body starts at `iteration-start`.

## Ask a person first (`human-input`)

<!-- check: workflow approve.yaml -->
```yaml
version: "1"
name: approve
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: amount, type: number, required: true }
    - id: review
      type: human-input
      prompt: "Refund {{#start.amount#}} EUR?"
      form:
        fields:
          - { name: note, label: Comment, type: text, required: false }
      actions:
        - { id: approve, title: Approve }
        - { id: reject, title: Reject }
    - { id: done, type: answer, answer: "Refunded. {{#review.note#}}" }
    - { id: stop, type: answer, answer: "Not refunded." }
  edges:
    - { source: start, target: review }
    - { source: review, target: done, handle: approve }
    - { source: review, target: stop, handle: reject }
```

<!-- check: sh -->
```sh
graphrt run approve.yaml --input amount:=20 --snapshot-out paused.json || test $? -eq 3
graphrt run approve.yaml --resume paused.json --resume-input 'review={"action":"approve","values":{"note":"ok"}}'
# => Refunded. ok
```

The first run pauses with exit code 3 and writes the snapshot. Resume with
the action id and the form values.

## Call an HTTP API with a secret

<!-- check: workflow weather.yaml -->
```yaml
version: "1"
name: weather
env:
  - { name: WEATHER_TOKEN, type: secret }
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: city, type: text-input, required: true }
    - id: fetch
      type: http-request
      method: get
      url: "https://api.example.com/weather"
      params: [{ key: q, value: "{{#start.city#}}" }]
      authorization:
        type: api-key
        config: { type: bearer, api_key: "{{#env.WEATHER_TOKEN#}}" }
      timeout: { connect: 5, read: 30, write: 30 }
      retry: { max_retries: 2, interval_ms: 1000, backoff: 2.0 }
      on_error: { strategy: fail-branch }
    - id: ok
      type: end
      outputs:
        - { variable: forecast, value_selector: [fetch, json] }
    - id: failed
      type: answer
      answer: "The weather service failed: {{#fetch.error_message#}}"
  edges:
    - { source: start, target: fetch }
    - { source: fetch, target: ok }
    - { source: fetch, target: failed, handle: fail-branch }
```

Declare every secret in `env` with `type: secret` and give the value through
`--env-file` or the process environment. Secrets are masked in events, logs
and snapshots. `http-request` outputs `status_code`, `body`, `text`,
`headers`, `json` and `files`. Private and loopback addresses are refused
unless the run passes `--allow-private-network`.

## Split work into files (`workflow` node)

A `workflow` node runs another workflow file of the same folder as one step.
`inputs` must match the child's start variables, and `graphrt validate`
checks that.

<!-- check: workflow summary-line.yaml -->
```yaml
version: "1"
name: summary-line
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: store, type: text-input, required: true }
    - id: write
      type: template-transform
      template: "{{ store }} is done"
      variables: [{ variable: store, value_selector: [start, store] }]
    - id: end
      type: end
      outputs: [{ variable: text, value_selector: [write, output] }]
  edges:
    - { source: start, target: write }
    - { source: write, target: end }
```

<!-- check: workflow report.yaml -->
```yaml
version: "1"
name: report
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: store, type: text-input, required: true }
    - id: line
      type: workflow
      workflow: summary-line
      inputs:
        store: "{{#start.store#}}"
    - id: end
      type: end
      outputs: [{ variable: line, value_selector: [line, text] }]
  edges:
    - { source: start, target: line }
    - { source: line, target: end }
```

<!-- check: sh -->
```sh
graphrt run report.yaml --input store=Bandung
# => Bandung is done
```

## Repeat until done (`loop`)

<!-- check: workflow countdown.yaml -->
```yaml
version: "1"
name: countdown
graph:
  nodes:
    - id: start
      type: start
    - id: repeat
      type: loop
      loop_count: 10
      loop_variables:
        - { name: n, type: number, input_type: constant, value: 3 }
      break_conditions:
        - { variable_selector: [repeat, n], comparison_operator: "<=", value: "0" }
      logical_operator: and
    - { id: repeat_start, type: loop-start, parent: repeat }
    - id: step
      type: assigner
      parent: repeat
      items:
        - { variable_selector: [repeat, n], operation: "-=", input_type: constant, value: 1 }
    - id: end
      type: end
      outputs:
        - { variable: rounds, value_selector: [repeat, loop_round] }
  edges:
    - { source: start, target: repeat }
    - { source: repeat_start, target: step }
    - { source: repeat, target: end }
```

Body nodes change loop variables with an `assigner`. The loop outputs its
variables and `loop_round`.

## Text rules without code

`text-check` checks a draft against rules you write in the workflow (forbidden
words, required facts, paragraph counts) and `rule-check` checks values
against business rules. Run `graphrt nodes --kind text-check` and
`graphrt nodes --kind rule-check` for their fields. Prefer them to a `code`
node.

To stop the run when something that must hold does not (an export with no
rows), use `assert`: each `check` has an expression `that` that must be true,
a `message` and the value it saw goes into the error, and `graphrt run` exits
with a code other than 0. `rule-check` is the other way round (its `when` is
the problem, and flags have severities). `delay` pauses between steps.
