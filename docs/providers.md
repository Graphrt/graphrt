# Model providers

Model-backed nodes (`llm`, `question-classifier`, `parameter-extractor`,
`agent`) name a provider and a model:

```yaml
model: { provider: openai, name: gpt-6-luna, completion_params: { reasoning_effort: none } }
```

The provider name is resolved in the `ModelRegistry` host service. Providers
come from environment variables, from a providers file, or from code.

OpenAI takes tools on gpt-6-luna only with `reasoning_effort: none`, see
[Tools and reasoning on OpenAI models](#tools-and-reasoning-on-openai-models).

| Kind | Protocol | Cargo feature (`graphrt-llm`) |
| --- | --- | --- |
| `openai` | OpenAI-compatible chat completions | `openai` (default) |
| `anthropic` | Anthropic Messages API | `anthropic` (default) |
| `gemini` | Google Gemini `streamGenerateContent` (Gemini API or Vertex AI) | `gemini` |
| `bedrock` | AWS Bedrock Converse API (`converse-stream`) | `bedrock` |

All providers stream, support tool calling (parallel calls are assembled by
index, some OpenAI and DeepSeek models take tools only with reasoning off, see
[OpenAI-compatible](#openai-compatible)), report token usage, map provider errors to typed errors (rate limits
carry the provider's retry delay, so the engine waits the right amount before
retrying), and never print keys in `Debug` output or error messages.

## OpenAI-compatible

One implementation covers every server that speaks the chat-completions
protocol: OpenAI, Azure OpenAI, Groq, DeepSeek, OpenRouter, Together, Mistral,
Fireworks, xAI, Gemini's OpenAI-compatible endpoint, vLLM, llama.cpp server,
LM Studio and Ollama.

| Variables | Provider |
| --- | --- |
| `OPENAI_API_KEY`, optional `OPENAI_BASE_URL` | `openai` |
| `DEEPSEEK_API_KEY`, optional `DEEPSEEK_BASE_URL` (default `https://api.deepseek.com/v1`) | `deepseek` |
| `OLLAMA_HOST` (default `http://localhost:11434`; always registered) | `ollama` |
| `GRAPHRT_OPENAI_COMPAT_<NAME>_BASE_URL`, optional `GRAPHRT_OPENAI_COMPAT_<NAME>_API_KEY` | `<name>` (lower-case) |
| `GRAPHRT_ROUTER_URL`, `GRAPHRT_ROUTER_TOKEN`, `GRAPHRT_ROUTER_TEAM` and `GRAPHRT_ROUTER_ACTOR` (all four; without the team none is registered) | `graphrt` (Graphrt Credit: the router's OpenAI-compatible API, the service token as bearer, the team and the member in `x-graphrt-team` / `x-graphrt-actor`) |
| `AZURE_OPENAI_ENDPOINT` and `AZURE_OPENAI_API_KEY`, optional `AZURE_OPENAI_API_VERSION` | `azure-openai` |

### Azure OpenAI

`azure-openai` uses the resource's v1 API, `<endpoint>/openai/v1`: the model
name of a node is the **deployment name**, so one provider serves every
deployment of the resource (`model: { provider: azure-openai, name: gpt-4o-prod }`).

- `AZURE_OPENAI_ENDPOINT` is the endpoint the Azure portal shows
  (`https://<resource>.openai.azure.com/`; `cognitiveservices.azure.com` and
  `services.ai.azure.com` hosts work too). Only its scheme and host are used.
  It must be `https` (plain `http` only for `localhost`).
- The key goes in the `api-key` header, never in `Authorization` or the URL.
- Requests send `max_completion_tokens`, which reasoning deployments require
  and the others accept.
- The v1 API takes no `api-version`. Set `AZURE_OPENAI_API_VERSION` (sent as
  the `api-version` query parameter) only for preview features (`preview`).
- Only one of the two variables set registers nothing; a node naming
  `azure-openai` then fails with a hint naming the missing one.
- In code: `OpenAiConfig::azure(endpoint, key)`.

The older per-deployment URLs
(`/openai/deployments/<name>/chat/completions?api-version=...`) still work
through a providers file entry (below), one entry per deployment.

### Tools and reasoning on OpenAI models

graphrt calls OpenAI and Azure OpenAI through Chat Completions, which limits
what a model takes while it reasons:

- Tools (an `agent` with tools, and a `parameter-extractor` in its default
  mode): gpt-5.5, the gpt-5.6 models, gpt-6-sol and gpt-6-luna reason by
  default. Set `completion_params: { reasoning_effort: none }` for them,
  otherwise OpenAI refuses the request and the step fails with
  `model_bad_request`. gpt-5.4 and gpt-5.4-mini do not reason by default, so
  they take tools as long as the step sets no `effort` and no other
  `reasoning_effort`.
- GPT-6 Astra, GPT-6.1 Sol, GPT-6.2 Astra, GPT-6.2 Sol and GPT-6.3 Astra take
  no tools in Chat Completions. OpenAI says the same about GPT-6.1 Terra,
  while Azure OpenAI takes tools on it with `reasoning_effort: none`. Use
  another model for these steps.
- `temperature` and `top_p`: gpt-5.4, gpt-5.4-mini, gpt-6-luna and gpt-6-sol
  take them only without reasoning. Set `reasoning_effort: none`, or leave
  both out of the step and out of the provider's `defaults`.
- On `azure-openai` the rules belong to the model behind the deployment,
  whatever the deployment is called.

### DeepSeek

deepseek-flash and deepseek-v4-pro think by default, and that breaks tools:

- A step that uses tools needs `completion_params: { reasoning_effort: none }`,
  which turns thinking off. While the model thinks, DeepSeek wants its earlier
  thinking (`reasoning_content`) back in every request with tools, and graphrt
  does not send it. An `agent` then fails with `model_bad_request` after its
  first tool call, and an `agent` with `memory` can fail as soon as the
  history holds an earlier answer.
- DeepSeek also refuses a forced tool call while the model thinks, so a
  `parameter-extractor` in its default mode fails at once. Use the same
  setting or `reasoning_mode: prompt`.
- DeepSeek ignores `temperature` while the model thinks.
- Structured output: DeepSeek has a JSON mode but takes no JSON Schema, so a
  structured `llm` step fails with `model_bad_request`. Set
  `completion_params: { response_format: { type: json_object } }`, which
  replaces the schema in the request, and describe the fields in the prompt
  with the word JSON and an example. The step still checks the answer against
  the schema.

## Anthropic

| Variables | Provider |
| --- | --- |
| `ANTHROPIC_API_KEY`, optional `ANTHROPIC_BASE_URL` | `anthropic` |

Thinking: Claude 5 models think by default, and `effort` (below) sets how
much. Claude Opus 4.6, 4.7 and 4.8 and Sonnet 4.6 think only when asked, with
`completion_params: { thinking: { type: adaptive } }`. Claude 4.5 models, such
as `claude-haiku-4-5`, take extended thinking with a fixed budget instead:
`completion_params: { thinking: { type: enabled, budget_tokens: 2048 } }`. The
budget is at least 1024 and below `max_tokens` (4096 when not set). Claude 4.7
and later answer `type: enabled` with a 400 error. Signed thinking blocks are
kept and replayed automatically during tool use.

With `thinking` on, Claude Opus 4.5, Haiku 4.5, Opus 4.6 and Sonnet 4.6 take
only `temperature` 1 or a `top_p` from 0.95 to 1, and no `top_k`. graphrt does
not change other values, so the call fails with `model_bad_request` and does
not move on to a fallback. Leave the three out when you turn thinking on.

- Structured output: a node's JSON Schema is sent as native structured output
  (`output_config: {format: {type: json_schema, schema}}`), so the answer is
  constrained to the schema and the system prompt stays as written. This
  covers the models Anthropic lists for it: Claude Fable and Mythos, Opus 4.5
  and later, Sonnet 4.6 and later, Haiku 4.5 and later, and every model of
  generation 5. The schema is adapted to what the API accepts: every object
  gets `additionalProperties: false`, `oneOf` is sent as `anyOf`, and
  constraints the API cannot enforce (`minimum`, `maximum`, `multipleOf`,
  `minLength`, `maxLength`, `maxItems`, `minItems` above 1, string formats
  other than `date-time`, `time`, `date`, `duration`, `email`, `hostname`,
  `uri`, `ipv4`, `ipv6`, `uuid`) move into the property's `description`. The
  node still checks the answer against the schema as written, so they hold.
- Older models (`claude-sonnet-4-5`, `claude-opus-4-1`, Claude 3), model names
  that are not Claude ids (an alias of a proxy) and schemas the API refuses
  get the schema in the system prompt, as before. A schema is refused for
  `not`, recursion, an external `$ref`, `additionalProperties` other than
  `false`, `patternProperties`, an object that lists no properties (the API
  would only answer `{}`), `anyOf` next to `type` or `properties`, or more
  than 24 optional or 16 union-typed properties; for a model that takes the
  native format, the step's `warnings` then say why.
- An `output_config` in `completion_params` is merged into the request's own:
  its `format`, when set, is sent as is (and the prompt is not changed), and
  its other keys (such as `task_budget`) are kept.
- Effort: `completion_params: { effort: high }` (`low`, `medium`, `high`,
  `xhigh` or `max`) is sent as `output_config.effort`; any other value is a
  configuration error before the call. In code: `ChatRequest::with_effort`.

## Gemini

| Variables | Provider |
| --- | --- |
| `GEMINI_API_KEY` or `GOOGLE_API_KEY`, optional `GEMINI_BASE_URL` | `gemini` |

- The key is sent in the `x-goog-api-key` header, never in the URL.
- Function calling: Gemini function calls have no ids, so graphrt assigns
  stable ids and maps tool results back to function names.
- Thinking: thought parts stream as reasoning. Parts with a
  `thoughtSignature` are kept and replayed on the next turn, as Gemini
  requires for function calling with thinking models.
- Structured output: JSON Schemas are converted to Gemini's schema dialect
  (upper-case types, `nullable`, local `$ref`s inlined). Constraints Gemini
  cannot express (`additionalProperties`, non-string enums, unknown string
  formats...) are dropped and reported in the node's `warnings` metadata.
  Unresolvable `$ref`s and recursive schemas are configuration errors rather
  than an accept-anything schema.
- Finish reasons: a safety stop fails the node with `content_filter`
  (not retried); malformed function calls fail with a retryable `model_decode`.
- Images: `data:` URLs are sent inline; `https` URLs as `fileData`.
- Safety: a blocked prompt is an error naming the block reason; a response
  stopped by safety filters finishes with `content_filter`.
- Extra parameters: `safetySettings`, `cachedContent` and `labels` go to the
  request top level; anything else (`thinkingConfig`, `seed`, ...) goes into
  `generationConfig`.

### Gemini on Vertex AI

Google serves the same models on Vertex AI (Google Cloud), where a call is
signed in with a Google Cloud identity instead of an API key and billed to a
Google Cloud project. The CLI (`graphrt run`, `graphrt serve`) switches with
the variables Google's own SDKs read:

| Variable | Meaning |
| --- | --- |
| `GOOGLE_GENAI_USE_VERTEXAI` | `true` or `1`: the `gemini` provider is Vertex AI |
| `GOOGLE_CLOUD_PROJECT` | The project that is called and billed (required) |
| `GOOGLE_CLOUD_LOCATION` | `global` (default) or a region such as `asia-southeast1` |

The provider is still named `gemini` and the model names are the same, so a
workflow does not change. `GEMINI_API_KEY` and `GOOGLE_API_KEY` do not make a
`gemini` provider while Vertex AI is on (a providers file can still name a
Gemini API provider of its own, under another name). `--image-model
gemini/...` follows the same switch, and a knowledge config embeds through
Vertex AI with an embedder of `type: vertex` (`model`, optional `dimensions`
and `timeout_ms`; no key).

The identity is found the way Google's libraries find it, in this order: an
access token in `GOOGLE_OAUTH_ACCESS_TOKEN` (for example `gcloud auth
print-access-token`; it lasts an hour), the credentials file named by
`GOOGLE_APPLICATION_CREDENTIALS` (a service account key or a Google sign in),
the file of `gcloud auth application-default login`, and on Cloud Run, GCE or
GKE the metadata server. It needs `roles/aiplatform.user` in the project.
Tokens are cached and renewed; a refused one is asked again once.

```sh
export GOOGLE_GENAI_USE_VERTEXAI=true GOOGLE_CLOUD_PROJECT=my-project
gcloud auth application-default login   # once, on a developer machine
graphrt run flow.yaml
```

In a providers file, or for another host than the CLI, Vertex AI is a `gemini`
provider with `base_url`
`https://<region>-aiplatform.googleapis.com/v1/projects/<project>/locations/<region>/publishers/google`
(`https://aiplatform.googleapis.com/...` for `global`) and `auth: bearer`. The
bearer token is an OAuth access token; use a credential source (see below) to
refresh it, since access tokens expire.

## AWS Bedrock

| Variables | Provider |
| --- | --- |
| `AWS_REGION` (or `AWS_DEFAULT_REGION`) and `AWS_BEARER_TOKEN_BEDROCK` | `bedrock` (Bedrock API key) |
| `AWS_REGION` (or `AWS_DEFAULT_REGION`), `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, optional `AWS_SESSION_TOKEN` | `bedrock` (SigV4) |
| optional `BEDROCK_ENDPOINT_URL` | endpoint override (VPC endpoint, proxy) |

Without a region nothing is registered, so AWS keys set for other tools never
break startup.

- Authentication: Bedrock API keys are sent as `Authorization: Bearer`;
  access keys sign each request with AWS Signature Version 4. Only explicit
  credentials are read: there is no instance-metadata, SSO or profile-file
  credential chain. For temporary credentials, pass the session token.
- Model ids are inference profile or model ids such as
  `global.anthropic.claude-haiku-4-5-20251001-v1:0` or `amazon.nova-pro-v1:0`.
- Images must be inline `data:` URLs (PNG, JPEG, GIF, WebP).
- JSON output is requested with a system instruction.
- `tool_choice: none` keeps the tool definitions but cannot forbid tool use
  (Converse has no such option).
- Extra parameters: `guardrailConfig`, `performanceConfig`,
  `promptVariables`, `requestMetadata` and `additionalModelRequestFields` go to
  the request top level; anything else (for example `thinking` for Claude
  models) is merged into `additionalModelRequestFields`. Signed reasoning
  blocks are replayed automatically during tool use.

## Providers file

`--providers <file>` (or `$GRAPHRT_PROVIDERS`) declares providers without code.
Secrets are always read from environment variables named in the file.

```yaml
providers:
  - name: openrouter
    kind: openai
    base_url: https://openrouter.ai/api/v1
    api_key_env: OPENROUTER_API_KEY
    aliases: [or]
    models: { fast: meta-llama/llama-3.1-8b-instruct }
    defaults: { temperature: 0.2 }

  - name: azure
    kind: openai
    base_url: https://my.openai.azure.com/openai/deployments/gpt4o
    api_key_env: AZURE_OPENAI_KEY
    auth_header: api-key
    query: { api-version: "2024-06-01" }

  - name: claude
    kind: anthropic
    api_key_env: ANTHROPIC_API_KEY

  - name: gemini
    kind: gemini
    api_key_env: GEMINI_API_KEY

  - name: vertex
    kind: gemini
    base_url: https://us-central1-aiplatform.googleapis.com/v1/projects/my-project/locations/us-central1/publishers/google
    api_key_env: VERTEX_ACCESS_TOKEN
    auth: bearer

  - name: bedrock
    kind: bedrock
    region: us-east-1
    access_key_id_env: AWS_ACCESS_KEY_ID
    secret_access_key_env: AWS_SECRET_ACCESS_KEY
    session_token_env: AWS_SESSION_TOKEN   # optional

  - name: bedrock-key
    kind: bedrock
    region: eu-central-1
    api_key_env: AWS_BEARER_TOKEN_BEDROCK
```

Fields:

| Field | Kinds | Meaning |
| --- | --- | --- |
| `name`, `kind` | all | Provider name used by nodes; protocol. |
| `base_url` | all | Endpoint override (`${VAR}` allowed). For Bedrock it replaces `https://bedrock-runtime.<region>.amazonaws.com`. |
| `api_key_env`, `api_key_optional` | all | Variable holding the key (Gemini key or token, Bedrock API key). |
| `headers` | all | Extra headers (`${VAR}` allowed). |
| `aliases`, `models`, `defaults` | all | Extra provider names, model-name aliases, default parameters. |
| `prices` | all | Price per model name, `{gpt-6-luna: {input_per_million: 0.1, output_per_million: 0.5}}`, in any unit (a currency). The run's cost budget (`--max-cost-per-run`) is charged with it after every model response. Under a cost budget, a model without a price is refused (`price_missing`) before it is called. The `input_per_million` of an embedding model prices the embedding of the knowledge nodes ([workflow-format.md](workflow-format.md#what-embedding-costs)). |
| `auth_header`, `query` | `openai` | Custom key header, query parameters. |
| `auth` | `gemini` | `api-key` (default) or `bearer`. |
| `region`, `access_key_id_env`, `secret_access_key_env`, `session_token_env` | `bedrock` | Region and SigV4 credentials. |
| `cassettes`, `mode`, `upstream` | `replay` | Recorded responses: cassette directory (relative to the providers file), `replay` / `record` / `auto`, and the provider to record from. See [evals.md](evals.md#replay-deterministic-model-responses). |

Unknown fields and fields that do not apply to the provider kind are errors.

### Prices for providers of the environment

A top level `prices` prices providers the file does not configure, such as
the `openai` of `OPENAI_API_KEY`. A file may carry only prices:

```yaml
providers: []
prices:
  openai:
    gpt-6-luna: { input_per_million: 0.1, output_per_million: 0.5 }
```

A price for a provider the host does not have is not used, and the host says
so at start. A top level price wins over the `prices` of an entry.

An image model of `--image-model` is priced per image instead of per token,
under the same provider and model name:

```yaml
prices:
  gemini:
    gemini-3.1-flash-image: { per_image: 0.067 }
  openai:
    gpt-image-2.6-flare: { per_image: { 1024x1024: 0.04, default: 0.06 } }
```

See [files-and-images.md](files-and-images.md#prices-and-the-cost-budget).

### A bundle's providers file

A bundle's providers file brings prices only. The host configures every
provider, from its environment or its own `--providers`: nothing of the
bundle's file is built, so a bundle never adds a provider, never changes the
endpoint, headers or credentials of one, and never reads a variable of the
host. Its top level `prices` and the `prices` of its entries price the host's
providers (by name or alias) for the models the host leaves unpriced. A price
too low to be one (0 for both parts, or a part below a thousandth of the
cheapest the host gives that part for the same provider, or below 0.001 per
million when the host prices none), or one for a provider the host does not have, is not used, and the host
says so at start. A host that wants only its own prices passes
`--no-bundle-prices` (or `GRAPHRT_BUNDLE_PRICES=off`). A bundle whose file is not a valid providers config, or has
an invalid price, is refused when it is built and when it is opened.

## Dynamic credentials

Every built-in provider accepts an optional `CredentialSource` (field
`credentials` on its config). It is asked for a credential before each
request, so apps can read the user's own key from the platform keychain or
fetch short-lived tokens from a backend instead of shipping a key. When the
provider answers 401/403, the source is told to drop its cached credential and
the request is retried once.

For Gemini the credential is the API key (or the bearer token with
`auth: bearer`); for Bedrock it is sent as a bearer token (Bedrock API key).

Every provider (OpenAI-compatible, Anthropic, Gemini, Bedrock with a credential
source, TypeSafe) honours a `base_url` returned with the credential, so the
thin-proxy pattern works for all of them. That URL must be `https://` (plain
http only for localhost); static config headers are not sent when it points to
a different origin. Provider clients never follow redirects.

A providers file may also hold a `credentials` section (see
[credentials.md](credentials.md)). There, `kind` must be set unless the entry is
named `openai`, `anthropic`, `gemini`, `bedrock` or `typesafe`; only `env` and
`token_broker` sources are allowed (no host app); and an entry may not share its
name with a `providers` entry. A `typesafe` entry configures the System One
client used by `question-classifier` (typesafe engine) and `system-one` nodes.

## Live provider tests

Every provider is covered offline by in-test HTTP servers. On top of that,
`crates/graphrt-llm/tests/live_providers.rs` sends tiny real requests (at most
48 output tokens each) to OpenAI, Anthropic, Gemini, Bedrock and TypeSafe: a
streamed chat answer whose deltas must add up to the final text with usage
reported, and a forced tool call whose result is sent back and answered
(TypeSafe: one yes/no and one choice question). The tests only run with
`GRAPHRT_LIVE_PROVIDERS=1`, and each provider only when its credentials are set;
otherwise they print a skip line and pass. Credential values are scrubbed from
every failure message.

```sh
GRAPHRT_LIVE_PROVIDERS=1 OPENAI_API_KEY=... \
  cargo test -p graphrt-llm --features gemini,bedrock --test live_providers -- --nocapture openai::
```

| Provider | Credentials | Default model (override) |
| --- | --- | --- |
| `openai` | `OPENAI_API_KEY` | `gpt-4o-mini` (`GRAPHRT_LIVE_OPENAI_MODEL`) |
| `anthropic` | `ANTHROPIC_API_KEY` | `claude-haiku-4-5` (`GRAPHRT_LIVE_ANTHROPIC_MODEL`) |
| `gemini` | `GEMINI_API_KEY`, or `GOOGLE_OAUTH_ACCESS_TOKEN` + `GOOGLE_CLOUD_PROJECT` (Vertex AI) | `gemini-3.5-flash-lite` (`GRAPHRT_LIVE_GEMINI_MODEL`) |
| `bedrock` | `AWS_BEARER_TOKEN_BEDROCK`, or `AWS_ACCESS_KEY_ID` + `AWS_SECRET_ACCESS_KEY`; `AWS_REGION` (default `us-east-1`) | `us.anthropic.claude-haiku-4-5-20251001-v1:0` (`GRAPHRT_LIVE_BEDROCK_MODEL`) |
| `typesafe` | `TYPESAFE_API_KEY` (optional `TYPESAFE_BASE_URL`) | `jev-latest` (`GRAPHRT_LIVE_TYPESAFE_MODEL`) |
| `azure-openai` | `AZURE_OPENAI_ENDPOINT` + `AZURE_OPENAI_API_KEY` | every deployment in `GRAPHRT_LIVE_AZURE_OPENAI_DEPLOYMENTS` (comma-separated, default `gpt-4.1-mini`); the tool result is answered with `tool_choice: auto` |

OpenAI shuts down gpt-4o-mini on 14 January 2027. From then on set
`GRAPHRT_LIVE_OPENAI_MODEL` to a model that stays open, for example `gpt-5.4-mini`.

Azure OpenAI embeddings the way a host fills a bundle's `azure-openai` embedder:
`cargo test -p graphrt-rag --test live_azure_embeddings` with the same switch and
variables (deployment `GRAPHRT_LIVE_AZURE_OPENAI_EMBEDDING_DEPLOYMENT`, default
`text-embedding-3-small`). Neither runs in the nightly workflow (no Azure secret there).

Observed on gpt-5.4 deployments (2026-11-30): asked to answer a tool result with
`tool_choice: none` and nothing else, they often reply that they cannot fetch the data
instead of using it. An agent node's forced final turn therefore also sends a system
message telling the model to answer from the tool results it has
(`graphrt_llm::nodes::common::FINAL_TURN_INSTRUCTION`); `tests/live_final_turn.rs`
checks that on real models (`GRAPHRT_LIVE_OPENAI_MODELS`,
`GRAPHRT_LIVE_AZURE_OPENAI_DEPLOYMENTS`, `GRAPHRT_LIVE_BEDROCK_MODELS`).

The live tests of the runtime itself run on AWS Bedrock: token budgets and a
preempted agent loop (`live_budget.rs`), the context guard (`live_context.rs`),
long term memory (`live_memory.rs`), subagents (`live_subagents.rs`) and the
examples run by the `graphrt` binary (the `live_` tests of
`crates/graphrt-cli/tests/use_cases.rs`). They need the Bedrock credentials of the
table above and pick their models as follows.

| Kind | Default model | Override |
| --- | --- | --- |
| fast and cheap (budgets, context guard, provider matrix) | `us.anthropic.claude-haiku-4-5-20251001-v1:0` | `GRAPHRT_LIVE_BEDROCK_MODEL` |
| quality (memory, subagents) | `us.anthropic.claude-haiku-4-5-20251001-v1:0` (set the variable to `us.anthropic.claude-sonnet-4-6` for a final check) | `GRAPHRT_LIVE_BEDROCK_QUALITY_MODEL` |
| use cases | `global.anthropic.claude-haiku-4-5-20251001-v1:0`, the research agent too | `GRAPHRT_LIVE_USE_CASES_MODEL`, `GRAPHRT_LIVE_USE_CASES_QUALITY_MODEL` |

```sh
GRAPHRT_LIVE_PROVIDERS=1 AWS_ACCESS_KEY_ID=... AWS_SECRET_ACCESS_KEY=... \
  cargo test -p graphrt-llm --features context,memory,memory-graph,subagents,bedrock \
  --test live_budget --test live_context --test live_memory --test live_subagents -- --nocapture --test-threads=1
GRAPHRT_LIVE_PROVIDERS=1 AWS_ACCESS_KEY_ID=... AWS_SECRET_ACCESS_KEY=... \
  cargo test -p graphrt-cli --test use_cases live_ -- --ignored --nocapture --test-threads=1
```

A Bedrock account starts with a low request quota (10 requests a minute per model
on the test account), so the runtime tests wait and send again when a request is
refused with a rate limit. The context guard test sends about 750 000 input tokens
(under a dollar on Haiku). The failover tests (`live_failover.rs`,
`live_failover_gemini.rs`) stay on OpenAI, since an OpenAI outage is what they simulate.

The [`Live providers` workflow](../.github/workflows/live-providers.yml) runs
this matrix nightly and on manual dispatch (never on pull requests), one job per
provider, each job receiving only its own provider's secrets. A provider whose
repository secret is missing is skipped before anything is built; dispatching
with `require_secrets: true` turns a missing secret into a failure. The secrets
above are repository secrets; `AWS_REGION`, `TYPESAFE_BASE_URL` and the
`GRAPHRT_LIVE_<PROVIDER>_MODEL` overrides are repository variables.

The workflow reports on the provider accounts and does not gate a release. A
red night for one provider (an account out of credits, for example) leaves the
offline provider tests in CI as the check that a release depends on.
