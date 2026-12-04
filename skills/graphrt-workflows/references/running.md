# Running workflows

## `graphrt run`

<!-- check: workflow sum.yaml -->
```yaml
version: "1"
name: sum
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: a, type: number, required: true }
        - { variable: b, type: number, required: true }
    - id: add
      type: code
      code_language: javascript
      code: |
        function main({ a, b }) {
          return { sum: a + b };
        }
      variables:
        - { variable: a, value_selector: [start, a] }
        - { variable: b, value_selector: [start, b] }
      outputs:
        sum: { type: number }
    - id: end
      type: end
      outputs:
        - { variable: sum, value_selector: [add, sum] }
  edges:
    - { source: start, target: add }
    - { source: add, target: end }
```

<!-- check: sh -->
```sh
graphrt run sum.yaml --input a=2 --input b=3
# => 5
echo '{"a": 2, "b": 40}' > inputs.json
graphrt run sum.yaml --inputs-json inputs.json -o json
# => 42
```

| Flag | Use |
| --- | --- |
| `-i, --input key=value` | A start input. Values are strings converted to the declared type. `key:=json` forces JSON (`--input n:=42`, `--input 'tags:=["a","b"]'`). |
| `--inputs-json JSON` or `FILE` or `-` | All inputs as one JSON object: inline when it starts with `{`, else a file, or stdin. `--input` wins over it. |
| `--sys key=value` | A `sys` value, for example `--sys query="hi"` for chat workflows. |
| `-o text`, `json`, `events` | `text`: the answer as it streams (or the outputs as JSON). `json`: one result object. `events`: every engine event as NDJSON, the view for debugging. |
| `--env-file FILE` | Model keys and the workflow's declared `env` values. The file must be `chmod 600`. |
| `--providers FILE` | A providers file (endpoints, aliases, prices, `replay`). |
| `--model PROVIDER/NAME` | Use this model for every model node, for example `--model ollama/qwen2.5:14b`. |
| `--plugins DIR` | Load plugins from a folder. Repeatable. |
| `--mcp FILE` | MCP servers (`{"mcpServers": {...}}`) for `tool` and `agent` nodes. |
| `--knowledge FILE` | Knowledge base config for the knowledge nodes. |
| `--timeout-ms`, `--max-steps`, `--max-tokens-per-run`, `--max-cost-per-run` | Budgets of one run. |
| `--resume SNAPSHOT --resume-input node=json` | Resume a paused run (exit code 3 means it paused). |

The full list is `graphrt run --help`.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | The run failed |
| 2 | Invalid workflow or usage |
| 3 | The run paused, a snapshot was written |
| 4 | Aborted (Ctrl-C, timeout) |
| 5 | `graphrt eval`: the gate failed |

## Project config: `graphrt.yaml`

A project writes its flags once. Every key is optional, an unknown key is an
error, and relative paths are read against the folder of the file.

<!-- check: file graphrt.yaml -->
```yaml
plugins: [plugins]               # like --plugins
default_plugins: false           # like --no-default-plugins
env_file: { path: .env, optional: true }
providers: providers.yaml        # like --providers
model: openai/gpt-4o-mini        # like --model
run:
  timeout_ms: 300000
  max_tokens_per_run: 200000
```

<!-- check: file providers.yaml -->
```yaml
providers:
  - name: local
    kind: openai
    base_url: http://localhost:11434/v1
    api_key_env: OLLAMA_KEY
    api_key_optional: true
```

<!-- check: sh -->
```sh
mkdir -p plugins workflows
cp sum.yaml workflows/sum.yaml
graphrt inspect workflows/sum.yaml
# => graphrt.yaml
graphrt run workflows/sum.yaml --input a=1 --input b=1
# => 2
```

`graphrt inspect` shows the nodes, the inputs, the `env` names a workflow
reads and which `graphrt.yaml` was used. A flag beats the file. Keep secrets
in the env file, never in `graphrt.yaml`.

## Serving

`graphrt serve workflows/` serves every workflow of the folder over HTTP under
its file name: `POST /v1/workflows/<name>/runs` with `{"inputs": {...}}`, and
`"stream": true` for server sent events. Set an API key
(`--api-key-env GRAPHRT_API_KEY`) before it listens beyond localhost. See
`docs/serving.md` in the Graphrt repository.
