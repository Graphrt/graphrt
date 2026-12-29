# Model providers

A model node names `model: { provider, name }`. The provider comes from the
environment, from a providers file, or from a replay file for tests. Ask the
user which provider and model to use, and never write a key into a file the
project commits.

## From the environment

| Variables | Provider name |
| --- | --- |
| `OPENAI_API_KEY`, optional `OPENAI_BASE_URL` | `openai` |
| `ANTHROPIC_API_KEY` | `anthropic` |
| `GEMINI_API_KEY` or `GOOGLE_API_KEY` | `gemini` |
| `AWS_REGION` plus `AWS_BEARER_TOKEN_BEDROCK`, or AWS access keys | `bedrock` |
| `AZURE_OPENAI_ENDPOINT`, `AZURE_OPENAI_API_KEY` | `azure-openai` |
| `DEEPSEEK_API_KEY` | `deepseek` |
| `OLLAMA_HOST` (default `http://localhost:11434`, always registered) | `ollama` |
| `GRAPHRT_OPENAI_COMPAT_<NAME>_BASE_URL`, optional `..._API_KEY` | `<name>` |

Put the keys in `.env` (`chmod 600 .env`) and pass `--env-file .env`, or set
`env_file` in `graphrt.yaml`. `--model ollama/qwen2.5:14b` runs every model
node of a workflow on another model without editing it.

## A providers file

<!-- check: file providers.yaml -->
```yaml
providers:
  - name: openrouter
    kind: openai
    base_url: https://openrouter.ai/api/v1
    api_key_env: OPENROUTER_API_KEY
    defaults: { temperature: 0.2 }
  - name: claude
    kind: anthropic
    api_key_env: ANTHROPIC_API_KEY
  - name: local
    kind: openai
    base_url: http://localhost:11434/v1
    api_key_env: OLLAMA_KEY
    api_key_optional: true
    aliases: [openai]
    models: { gpt-5.4-mini: "qwen2.5:14b" }
prices:
  openai:
    gpt-5.4-mini: { input_per_million: 0.75, output_per_million: 4.5 }
```

<!-- check: workflow noop.yaml -->
```yaml
version: "1"
name: noop
graph:
  nodes:
    - { id: start, type: start }
    - { id: answer, type: answer, answer: "providers loaded" }
  edges:
    - { source: start, target: answer }
```

<!-- check: sh -->
```sh
OPENROUTER_API_KEY=placeholder ANTHROPIC_API_KEY=placeholder graphrt run noop.yaml --providers providers.yaml
# => providers loaded
```

- `kind` is `openai` (any compatible API), `anthropic`, `gemini`,
  `bedrock` or `replay`. Keys are read from `api_key_env`, never from the
  file.
- The check is lazy. A provider is built when a model node, a fallback or
  `--model` uses it, so an unset `api_key_env` of a provider nothing uses does
  not stop the run, and the file may list providers for other environments.
  A provider that is used and has no key fails the call with `provider
  openai: environment variable OPENAI_API_KEY is not set`. A fallback fails
  only when a call fails over to it. Set the key in `.env`, or mark a provider
  `api_key_optional: true` when it needs none. Mistakes in the entry itself
  (an unknown key, `region` on a non-Bedrock entry) are still errors when the
  file loads. `graphrt validate` does not read the providers file, so it does
  not report a missing key.
- `aliases: [openai]` makes workflows written for `openai` run on this
  provider, and `models` maps model names.
- `prices` (per million tokens, any currency) are needed for
  `--max-cost-per-run`. Under a cost budget a model without a price is refused
  with `price_missing`.
- Unknown keys are errors. Pass the file with `--providers` or `providers:`
  in `graphrt.yaml`.

## Fallback models

<!-- check: skip a node fragment -->
```yaml
model:
  provider: openai
  name: gpt-5.4-mini
  fallbacks:
    - { provider: anthropic, name: claude-haiku-4-5 }
```

A call moves to the next model on server errors, network errors and timeouts
before the first token, never on authentication errors or invalid requests.
Every fallback provider needs its own key.
