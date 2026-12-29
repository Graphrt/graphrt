# Testing workflows

## `graphrt eval`

An eval file lists test cases: start inputs (`vars`) and assertions on the
result. Paths are relative to the eval file. `graphrt eval` exits with 5 when
the pass rate is below the gate, so it works as a CI step.

<!-- check: workflow greet.yaml -->
```yaml
version: "1"
name: greet
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: name, type: text-input, required: true }
    - id: greet
      type: template-transform
      template: "Hello, {{ name }}."
      variables: [{ variable: name, value_selector: [start, name] }]
    - id: end
      type: end
      outputs: [{ variable: greeting, value_selector: [greet, output] }]
  edges:
    - { source: start, target: greet }
    - { source: greet, target: end }
```

<!-- check: file greet.eval.yaml -->
```yaml
description: Greets by name.
workflow: greet.yaml
defaultTest:
  assert:
    - { type: latency, threshold: 2000, weight: 0 }
tests:
  - id: plain
    vars: { name: Ada }
    assert:
      - { type: equals, value: "Hello, Ada." }
  - id: uses-the-name
    vars: { name: Linus }
    assert:
      - { type: starts-with, value: "Hello, {{name}}" }
      - { type: not-icontains, value: "ada" }
gate:
  pass_rate: 1.0
```

<!-- check: sh -->
```sh
graphrt eval greet.eval.yaml
# => gate: PASSED
graphrt eval greet.eval.yaml --output results.json --junit junit.xml
```

Assertion types:

| Kind | Types |
| --- | --- |
| Output | `equals`, `contains`, `icontains`, `contains-any`, `contains-all`, `starts-with`, `regex`, `is-json`, `json-schema`, `numbers` |
| Budgets | `latency`, `tokens` |
| Agent tools | `trajectory:tool-used`, `trajectory:tool-sequence`, `trajectory:tool-args-match`, `trajectory:step-count` |
| Retrieval | `retrieval:recall-at-k`, `retrieval:precision-at-k`, `retrieval:mrr` |
| Judges | `judge`: a workflow (usually one `llm` node) that scores the output |

Model graded types of other tools (`llm-rubric`, `factuality`) are unknown:
write a `judge` workflow instead. Any type takes a `not-` prefix. `transform: outputs.greeting` asserts on one
output instead of the default. `weight: 0` reports without failing. A
`dataset: cases.jsonl` adds cases from a file. `--trials N` runs each case N
times for flaky model output, `--baseline results.json` fails on regressions.
The release binaries include `graphrt eval`. A build from source needs the
`eval` cargo feature.

## Model workflows offline: replay

A `replay` provider serves recorded model responses ("cassettes") instead of
calling the model, keyed by a hash of the exact request. Record once with a
real key, commit the cassettes, and tests run offline, free and the same every
time.

<!-- check: file providers.replay.yaml -->
```yaml
providers:
  - name: openai
    kind: replay
    cassettes: cassettes
    mode: replay
    upstream: { kind: openai, api_key_env: OPENAI_API_KEY }
```

<!-- check: workflow summarize.yaml -->
```yaml
version: "1"
name: summarize
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: text, type: paragraph, required: true }
    - id: write
      type: llm
      model: { provider: openai, name: gpt-5.4-mini, completion_params: { temperature: 0 } }
      prompt_template:
        - { role: system, text: "Summarize in one sentence." }
        - { role: user, text: "{{#start.text#}}" }
    - id: answer
      type: answer
      answer: "{{#write.text#}}"
  edges:
    - { source: start, target: write }
    - { source: write, target: answer }
```

Without a cassette the run stops and says so, no key needed:

<!-- check: sh -->
```sh
graphrt run summarize.yaml --providers providers.replay.yaml --input text="Graphrt runs workflows." || test $? -eq 1
# => no cassette for this request
```

Record, then replay:

<!-- check: skip calls the real model -->
```sh
GRAPHRT_REPLAY_MODE=record graphrt run summarize.yaml --env-file .env \
  --providers providers.replay.yaml --input text="Graphrt runs workflows."
graphrt run summarize.yaml --providers providers.replay.yaml --input text="Graphrt runs workflows."
```

- An eval file takes `providers: providers.replay.yaml`, so the whole suite
  replays.
- A changed prompt, tool list or model parameter is a new request: record
  again after changing the workflow.
- Cassettes hold full prompts and answers. Review them like any fixture and
  never record prompts that carry secrets.

## In CI

<!-- check: skip CI commands for a project, the files are examples -->
```sh
for f in workflows/*.yaml; do graphrt validate "$f" || exit 1; done
graphrt eval evals/support.eval.yaml --junit junit.xml
```

Validate every workflow, then run the eval suites with replayed providers, so
CI needs no model key.
