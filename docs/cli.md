# The `graphrt` CLI

```
graphrt run <workflow>       Run a workflow and stream its output
graphrt validate <workflow>  Parse and validate without running (every error, with positions)
graphrt schema               JSON Schema of workflow documents for this build's node kinds
graphrt inspect <workflow>   Show nodes, inputs, env variables and missing node kinds
graphrt nodes [--json] [--kind K]  The node catalog: built-ins plus plugins (with config JSON Schemas)
graphrt serve <file|dir>     HTTP + SSE API
graphrt eval <file.eval.yaml>  Evaluate a workflow against test cases; gate CI on the pass rate
graphrt kb ingest|query|sync Fill, query and sync a knowledge base
graphrt plugin list|install|search|remove|info|run|new   Manage plugins
graphrt version              Version and enabled features
```

Workflows can be YAML (`.yaml`, `.yml`) or JSON.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | The run failed |
| 2 | Invalid workflow or command-line usage |
| 3 | The run paused (snapshot written) |
| 4 | The run was aborted (e.g. Ctrl-C, timeout) |
| 5 | `graphrt eval`: the gate failed (pass rate below `gate.pass_rate`); configurable with `--fail-exit-code` |

## `graphrt run`

| Flag | Description |
| --- | --- |
| `-i, --input key=value` | Start input. Values are strings (converted to the declared type by the start node); values starting with `[` or `{` are parsed as JSON. Use `key:=json` to force JSON (`--input n:=42`). Repeatable. |
| `--inputs-json JSON\|FILE\|-` | JSON object with start inputs: the JSON itself when the value starts with `{`, else a file, or `-` for stdin. A file whose name starts with `{` is still read as a file. `--input` flags override it. |
| `--sys key=value` | System variable (`sys.*`), e.g. `--sys query="hi"`, `--sys 'history:=[...]'`. JSON that looks like a file value (`{"$file": true, ...}`) stays plain data: attach files with `--file`. |
| `--file PATH` | Attach a local file to the run as `sys.files`, which `vision` and `document-extractor` take: `--file receipt.jpg --file photo.HEIC`. Its type comes from its first bytes, as for a workspace upload. The run's nodes read that file and no other path through it, and the file value carries its name, not its path. Repeatable; not with `--sys files=...` or `--resume`. See [vision](files-and-images.md#vision). |
| `-o, --output text\|json\|events` | `text` (default): live ordered answer text on stdout, or the outputs as JSON when the workflow has no answer; status on stderr. `json`: one result object; when nodes failed in a run that still succeeded (handled by an error strategy, or an item of an `iteration` in `continue-on-error` or `remove-abnormal-output` mode), it adds `errors`: `[{"node_id", "frame", "error_type", "error", "handled"}]`, where `frame` is `<iteration>[<index>]` for an item. `text` prints these failures as warnings. `events`: every event as NDJSON. |
| `--env-file FILE` | dotenv file. Supplies model keys and the workflow's declared `env.*` variables. On Linux and macOS it is refused when users other than its owner may read or change it (any group or other permission bit, as ssh refuses a shared key): `chmod 600 FILE`. Errors name the file, never a value in it. Also for `serve`, `eval` and `kb`. |
| `--allow-shared-env-file` | Load an env file other users may read (a mounted container secret whose mode cannot change). Also `$GRAPHRT_ALLOW_SHARED_ENV_FILE=1`. |
| `--mcp FILE` | MCP servers (`{"mcpServers": {...}}`) available to `tool` and `agent` nodes. |
| `--allow-private-network` | Allow `http-request` to reach private / loopback addresses. |
| `--providers FILE` | Model providers file (YAML/JSON), layered over the environment providers. Defaults to `$GRAPHRT_PROVIDERS`. See below. |
| `--model PROVIDER/NAME` | Use this model for every `llm`, `question-classifier`, `parameter-extractor` and `agent` node, e.g. `--model ollama/qwen2.5:14b`. The name may contain `/`. Each node keeps its `completion_params`, so a value the new model refuses makes the call fail. For `openai/gpt-6-luna`, steps with tools must set `reasoning_effort: none` in the workflow (see [providers](providers.md#tools-and-reasoning-on-openai-models)). |
| `--allow-python-subprocess` | Run `python3` code nodes in a local subprocess (isolated interpreter, empty environment, temp working dir, CPU/memory/file-size `ulimit`s, timeout). **Not a security sandbox** — only for trusted workflows. |
| `--workspace DIR` | Give agents a file workspace in `DIR` (created when missing, or `s3://bucket/prefix` in a build with the `files-s3` feature, see [object storage](files-and-images.md#object-storage)): registers the `files` tools (`files/list`, `read`, `search`, `write`, `info`, `delete`), which work inside it and nowhere else. See [files and images](files-and-images.md). |
| `--workspace-read-only` | No `files/write` and no `files/delete`. Needs `--workspace`. |
| `--workspace-per-user` | One private directory and quota per user: agent nodes must send `tool_context: { files: { scope: ... } }`, and calls without a scope are refused. Needs `--workspace`. |
| `--workspace-api key\|users` | `serve` only. Serve the workspace under `/v1/files` (list, upload, download, delete). `key`: for the API key. `users`: also for verified end users (`--verify-jwt`), each inside their own directory, which needs `--workspace-per-user`. Off unless given. See [the workspace over HTTP](files-and-images.md#the-workspace-over-http). |
| `--document-tools` | Add the `documents` tools to the workspace: `documents/create_pdf`, `create_docx` and `create_xlsx` write PDF, Word and Excel files. Needs `--workspace`. See [creating documents](files-and-images.md#creating-documents). |
| `--image-tools` | Add the `image` tools to the workspace: `image/info`, `view` (the model sees the image), `resize`, `convert`, `thumbnail`. Needs `--workspace`. See [images](files-and-images.md#images). |
| `--image-model [PROVIDER/]NAME` | Add `image/generate`, backed by this image model. `NAME` or `openai/NAME` (for example `gpt-image-2.6-flare`): the OpenAI images API, key from `$OPENAI_API_KEY`, endpoint from `$OPENAI_BASE_URL`. `gemini/NAME` (for example `gemini/gemini-3.1-flash-image`): the Gemini API, key from `$GEMINI_API_KEY` or `$GOOGLE_API_KEY`, endpoint from `$GEMINI_BASE_URL`, or Vertex AI with `$GOOGLE_GENAI_USE_VERTEXAI=true` ([providers.md](providers.md#gemini-on-vertex-ai)). Needs `--image-tools`. A `per_image` price in the providers file prices each image ([files-and-images.md](files-and-images.md#prices-and-the-cost-budget)). |
| `--timeout-ms MS` | Abort the run after this long. |
| `--max-steps N` | Maximum node executions. |
| `--max-tokens-per-run N` | Tokens (prompt and completion) a run may use, child runs included. Charged after every model response. An agent that cannot afford another tool turn answers without tools. Also on `serve`, where a request may set a lower `limits.max_total_tokens`. |
| `--max-cost-per-run AMOUNT` | Cost a run may reach, in the price unit of the providers file (`prices` per model, `per_image` for the model of `--image-model`), for example `0.50`. What a run cost is in its `usage.cost_micros`. Models without a price cost nothing. Model calls in parallel (a parallel `iteration`) hold what they may cost, so a run passes the limit by at most one call; when the budget stops a run, the items an `iteration` finished are printed with the failure (`partial` in `-o json`). Both are left out of the slim builds (feature `parallel-budget`). Also on `serve` (`limits.max_cost_micros` per request, in millionths). |
| `--resume SNAPSHOT` | Resume a paused run. |
| `--resume-input node=json` | Input for a paused node, e.g. `review={"action":"approve","values":{}}`. Repeatable. |
| `--snapshot-out FILE` | Where to write the snapshot on pause (default `<workflow>.snapshot.json`). |
| `--session-id ID`, `--user-id ID`, `--tag TAG`, `--metadata key=value` | Caller context stamped on every OpenTelemetry span of the run (`session.id`, `user.id`, `langfuse.*`); see [observability](observability.md#sessions-users-tags-and-metadata). `--tag` and `--metadata` repeat. |
| `--plugins DIR` | Plugin directory: one plugin, a directory of plugins, or a `.wasm` module. Searched before `$GRAPHRT_PLUGIN_PATH` and `~/.graphrt/plugins`. Repeatable. Also accepted by `serve`, `validate`, `inspect`, `nodes` and `plugin list/info`. |
| `--no-default-plugins` | Ignore `$GRAPHRT_PLUGIN_PATH` and `~/.graphrt/plugins`. |
| `--record FILE` | Make every call for real and write it to a recording: models, tools, plugins and HTTP requests, with their inputs and outputs, credentials removed. See [recording and replaying runs](recording.md). |
| `--replay FILE` | Serve the calls from a recording: same answers, no network, no cost. A call the recording does not have fails the run and names the node and what differs. |
| `--estimate` | Print what the run is expected to cost (rupiah and dollars, with a range) and stop without running. With `--replay FILE` the figure comes from that recording. Needs a router (`--router-url`, `$GRAPHRT_ROUTER_URL`). See [cost](cost.md). |
| `--record-missing` | With `--replay`: make the calls the recording lacks for real and add them to it. |
| `--record`, `--replay`, `--record-missing`, `--redact`, `--ignore` | The same flags on `graphrt serve` and `graphrt eval`. See [recording and replaying runs](recording.md#serving-and-evals). `graphrt recording show FILE` and `graphrt recording diff A B` read recordings. |
| `--redact FIELD`, `--ignore FIELD` | With `--record` or `--replay`: a field to keep out of the recording, and a field a replay does not compare (a name or a dotted path). Repeatable. |
| `--config FILE` | Project config to read instead of the one found next to the workflow (see [project config](#project-config-graphrtyaml)). Also on `validate`, `inspect` and `serve`. |
| `--no-config` | Read no project config. |

Ctrl-C aborts the run and cancels in-flight nodes.

Every run gets two system variables, unless `--sys` sets them:
`sys.workflow_dir`, the absolute folder of the workflow file, and
`sys.run_dir`, the folder `graphrt run` was started in. A workflow reads a
file next to it whatever the current directory is
(`data_dir: "{{#sys.workflow_dir#}}/../data"`), and plugins receive both in
every `node.run` request (see [plugins](plugins.md#noderun)).

### Project config (`graphrt.yaml`)

A project that runs its workflows with the same flags every time writes them
once in `graphrt.yaml`, and `graphrt run workflows/report.yaml` needs nothing
else. `run`, `validate`, `inspect` and `serve` read the first `graphrt.yaml`
(or `graphrt.yml`) in the workflow's folder (for `serve`, the served folder) or
a folder above it, else in the current directory or a folder above it. `--config FILE` names another one and
`--no-config` reads none. `graphrt inspect` shows which file was read and what
it sets.

```yaml
# graphrt.yaml at the root of the project
plugins: [plugins]                   # like --plugins, searched before the default paths
default_plugins: false               # like --no-default-plugins
trust_plugins: [sales]               # like --trust-plugin
env_file: ~/.config/shop/report.env  # like --env-file: a missing or shared file is an error
# env_file: { path: ~/.config/shop/report.env, optional: true }   # missing: use the process environment
providers: providers.yaml            # like --providers
mcp: mcp.json                        # like --mcp
knowledge: kb.yaml                   # like --knowledge
workflows: workflows                 # like run --workflows
model: openai/gpt-5.4-mini           # like --model
plugin_env:                          # settings of process plugins, by plugin name
  pptx-template:
    PPTX_TEMPLATE_INPUT_DIRS: ./data,./templates
    PPTX_TEMPLATE_OUTPUT_DIR: ./out
recording:                           # like --record / --replay, for every run
  file: recordings/{workflow}.jsonl  # {workflow}: the workflow file's name without its extension
  mode: replay                       # record | replay | auto (replay and add what is missing)
  redact: [email]                    # like --redact
  ignore: [request_id]               # like --ignore
run:
  timeout_ms: 900000                 # like --timeout-ms
  max_steps: 5000                    # like --max-steps
  max_tokens_per_run: 200000         # like --max-tokens-per-run
  max_cost_per_run: 0.50             # like --max-cost-per-run
```

Every key is optional and an unknown key is an error. Relative paths are read
against the folder of `graphrt.yaml`, `~/` against the home folder. A flag wins
over the file (plugin folders of `--plugins` are searched first, then the
file's), and the file wins over the environment (`$GRAPHRT_PROVIDERS`). The
file holds paths and budgets only: keep secrets in the env file it names.

`plugin_env` gives process plugins the settings they read from their
environment (folders, limits, modes), so a project runs with `graphrt run` and
nothing exported in the shell. Plugins start with a clean environment (see
[plugins](plugins.md#security-model)); each variable here must be one the
plugin's `permissions.env` asks for, else the plugin does not load and the
error names the variables it does ask for. The value goes into the plugin's
process environment and wins over a variable of the same name in the host
environment. Values are texts (numbers and booleans as written); every
comma-separated item that starts with `./`, `../` or `~/` (or is `.` or `~`)
is made absolute against the folder of `graphrt.yaml`, other items stay as
written. `graphrt inspect` lists the variable names, not their values. Secrets
do not belong here: a plugin that needs one reads it from the host
environment, as before.

`env_file: { path: ..., optional: true }` lets the same project run where the
file does not exist and the variables come from the environment, such as a
container with its secrets as environment variables: a missing file is skipped
with a note on stderr. A file that exists is read as before, and a `--env-file`
flag still wins. The plain form keeps refusing a missing file.

### Environment variables

Only variables declared in the workflow's `env` section are exposed to it,
taken from `--env-file` first, then the process environment.

Model providers are configured from the environment:

| Variables | Provider name in workflows |
| --- | --- |
| `OPENAI_API_KEY`, optional `OPENAI_BASE_URL` | `openai` |
| `ANTHROPIC_API_KEY`, optional `ANTHROPIC_BASE_URL` | `anthropic` |
| `OLLAMA_HOST` | `ollama` |
| `GRAPHRT_OPENAI_COMPAT_<NAME>_BASE_URL`, optional `..._API_KEY` | `<name>` |

### Providers file

`--providers` declares any number of endpoints without code. Keys are read from
the environment (`api_key_env`), never from the file; `${VAR}` in `base_url`,
`headers` and `query` values is substituted from the environment.

```yaml
providers:
  - name: openrouter
    kind: openai                     # openai (any compatible API) | anthropic
    base_url: https://openrouter.ai/api/v1
    api_key_env: OPENROUTER_API_KEY
    headers: { HTTP-Referer: "${SITE_URL}" }
    defaults: { temperature: 0.2, max_tokens: 1024 }   # used when a node sets none
  - name: azure
    kind: openai
    base_url: https://my.openai.azure.com/openai/deployments/gpt4o
    api_key_env: AZURE_OPENAI_KEY
    auth_header: api-key
    query: { api-version: "2024-06-01" }
  # Run workflows written for `openai/gpt-5.4-mini` on a local model:
  - name: local
    kind: openai
    base_url: http://localhost:11434/v1
    api_key_env: OLLAMA_KEY
    api_key_optional: true
    aliases: [openai]                # `provider: openai` now resolves here
    models: { gpt-5.4-mini: "qwen2.5:14b" }  # model-name aliases
```

Providers from the file win over environment providers with the same name,
and an alias shadows an environment provider of that name. Unknown keys are
errors.

A `kind: replay` entry serves recorded responses ("cassettes") instead of
calling a model, for deterministic, offline runs; `mode: record` or `auto`
records them from an `upstream` provider. See
[evals.md](evals.md#replay-deterministic-model-responses).

## `graphrt estimate` and `graphrt savings`

`graphrt estimate WORKFLOW [--recording FILE] [--model PROVIDER/NAME] [--json]` shows the cost of a run
before it runs. `graphrt savings WORKFLOW --recording FILE [--yes] [--max-test-cost-idr RP]
[--max-candidates N] [--candidate MODEL] [--provider NAME] [--judge] [--json]` shows which cheaper models are
worth trying and what the test costs, and with `--yes` tries them and says which nodes to move. Both
take `--router-url URL` (or `$GRAPHRT_ROUTER_URL`, with the token in `$GRAPHRT_ROUTER_TOKEN`). See
[cost](cost.md).

## `graphrt trace`

```
graphrt run report.yaml --provenance-out report.provenance.json
graphrt trace report.provenance.json                 # every fact, what each narrative cited and could not source
graphrt trace report.provenance.json won_value       # one fact: its value, where it came from, who cited it
graphrt trace report.provenance.json --number "245.5 million"   # the fact that holds a figure of the report
graphrt trace report.provenance.json --json          # the file itself
```

`--provenance-out FILE` of `graphrt run` writes the facts of the run's `fact-set` nodes and the
citations of its `llm` nodes (`grounding.cite`) as JSON, also when the run fails. A figure no
fact holds exits with code 2. See [Provenance](provenance.md). Behind the `provenance` feature
(the default CLI has it).

## `graphrt heal`

`graphrt heal WORKFLOW --recording FILE [--also FILE]... --propose-model PROVIDER/NAME` proposes a fix for a workflow whose run failed because something outside it changed, proves it against the recordings and shows it as a diff. It needs the cargo feature `heal` (in the release binaries). See [workflows that mend themselves](self-healing.md).

## `graphrt eval`

Runs a workflow against the test cases of an eval file (Promptfoo-shaped
`tests` / `assert`, plus an optional JSONL dataset), prints a line per test as
it finishes and a summary, and exits with 5 when the gate fails (pass rate,
pass^k, calibration thresholds or regressions against `--baseline`). The workflow is compiled once and the tests run
in-process, `-j` at a time.

| Flag | Description |
| --- | --- |
| `-j, --concurrency N` | Tests running at the same time (default 4). |
| `--filter PATTERN` | Only tests whose id or a tag matches (`*` wildcards). Repeatable. |
| `--trials N` (alias `--repeat`) | Run every test N times; report pass@k and pass^k per test. |
| `-o, --output FILE` | JSON results (`schema_version: 2`); also the input of a later `--baseline`. |
| `--baseline FILE` | Compare with earlier results; a regression beyond the tolerances fails the gate. |
| `--judge-model PROVIDER/NAME` | Override the model of the judge workflows (`--model` never applies to judges). |
| `--junit FILE` | JUnit XML. |
| `--pass-rate RATE` | Override the gate. |
| `--fail-exit-code CODE` | Exit code of a failed gate (default 5). |
| `--include-events` | Add the run events to the JSON results. |
| `--timeout-ms`, `--providers`, `--model`, `--knowledge`, `--mcp`, `--plugins`, `--env-file`, ... | As for `run`; `--timeout-ms` applies per test. |
| `--files-dir DIR`, `--memory-dir DIR`, `--memory-tenant NAME`, `--memory-embedder SPEC` | As for `serve`: the folder of `local_file` references, and the store, tenant and embedder of the long term memory of `agent` nodes. |
| `--trust-key HEX`, `--bundle-env NAME`, `--bundle-env-allow-credential NAME`, `--no-bundle-prices`, `--bundle-process-plugins` | What a bundle (`.grt`) may be, get and run, as for `serve` (see [bundles](bundles.md)). |
| `--plugin-sandbox MODE`, `--plugin-sandbox-level LEVEL`, `--otel-stdout` | The plugin sandbox (see [plugin sandbox](plugin-sandbox.md)) and OpenTelemetry spans on stderr, as for `run`. |

See [evals.md](evals.md) for the file format, the assertion types, replay
cassettes, CI and Promptfoo interop.

## `graphrt serve`

```
graphrt serve <workflow-file|directory> [--addr 127.0.0.1:8080] [--api-key-env GRAPHRT_API_KEY]
              [--max-body-bytes N] [--env-file] [--mcp] [--allow-private-network]
              [--providers FILE] [--model PROVIDER/NAME] [--allow-python-subprocess]
              [--timeout-ms] [--max-steps] [--input-header INPUT=HEADER]...
              [--verify-jwt INPUT [--jwt-jwks-url URL] [--jwt-secret-env VAR]
               [--jwt-issuer ISS] [--jwt-audience AUD] [--user-rate-limit N]
               [--user-events answer|all]]
              [--evaluators FILE] [--otel | --otel-preset NAME]
              [--webhooks FILE] [--deployment NAME]
              [--trust-gateway [--reclaim-grace-secs N]]
              [--insecure-open] [--allow-unsigned-snapshots]
```

Each workflow file is served under its file stem and compiled once at startup.
If the variable named by `--api-key-env` is set, every `/v1` request needs
`Authorization: Bearer <key>`.

Without that key the server starts only on loopback, a Unix socket or a named
pipe. On any other address it refuses to start, because anyone who reaches the
port could start runs with its credentials. `--insecure-open` starts it anyway
(with a warning), for a server behind something that authenticates callers
itself. An agent behind a gateway (`--trust-gateway`) without a key starts
there, and serves only the signed `/internal/v1` routes and the health checks.

A paused run's `snapshot` comes with a `snapshot_signature`. A resume that
sends the snapshot back must send that signature with it, unchanged.
`--allow-unsigned-snapshots` accepts unsigned snapshots as before 1.0. See
[serving.md](serving.md#resuming).

`--input-header user_jwt=X-User-Authorization` passes a per-user credential from
a request header (leading `Bearer ` stripped) to the start input `user_jwt` of
new and resumed runs, as a secret. The input must be declared `type: secret`;
a missing header for a required input is `401`. See
[serving.md](serving.md#per-user-credentials-from-headers).

`--verify-jwt user_jwt` also verifies that header as a JWT (JWKS with
`--jwt-jwks-url`, or an HS256 secret with `--jwt-secret-env`; `--jwt-issuer`,
`--jwt-audience`) and lets a valid token start runs without the API key; an
invalid one is `401`. It needs an API key (the server refuses to start without
one). `--user-rate-limit N` caps runs per minute per token
`sub` (`429` with `Retry-After`). A user-token response carries only the
answer, the final result and pause prompts; `--user-events all` streams every
event. See
[serving.md](serving.md#verifying-end-user-jwts).

For browsers: `--cors-origin ORIGIN` (repeatable) lets pages of that origin
call the API, `--chat WORKFLOW[=INPUT]` serves a chat page at `/chat/` and the
widget script `/chat/embed.js` (`--chat-access key|users|guests`,
`--chat-title`, `--chat-guest-rate-limit`, `--chat-guest-budget`, and
`--chat-mermaid FILE` to draw diagrams),
`--conversations` keeps chat history on the server
(`--conversation-max-messages`, `--conversations-per-user`,
`--conversation-ttl-days`), and `--user-resume` lets users answer the questions
of their own paused runs. All are off unless given. See [web.md](web.md).

For watching and approving from a phone: `--monitor` serves a monitoring page
at `/monitor/` (runs, run details, the approvals inbox) that can be installed
as an app, `--devices` pairs devices with tokens that only read runs and
resolve approvals (`/v1/devices`), `--approvals` serves the inbox
(`/v1/approvals`), `--expire-approvals` carries out `on_expire` of
`human-input` requests past their time limit, `--push CONTACT` sends push
notifications when a run fails or waits for a person, and `--public-url URL`
names the address pairing links use. `--monitor` turns on `--devices` and
`--approvals`. All are off unless given. See [monitoring.md](monitoring.md).

For talking to customers on a messaging channel: `--channel telegram=WORKFLOW`,
`--channel whatsapp=WORKFLOW`, `--channel slack=WORKFLOW` or
`--channel teams=WORKFLOW` (repeatable, `=INPUT` names the start input that
takes the message) answers each customer in a conversation of their own,
with the credentials from the environment or `--env-file`. `--channels FILE`
configures several bots, allowed senders, group chats, approvers and the
server's own sentences. `--channel-rate-limit N` and `--channel-budget N` limit
the messages a minute of one customer and of all customers of a channel. A
channel turns on `--conversations`. All are off unless given. See
[channels.md](channels.md) and [slack-teams.md](slack-teams.md).

`--console console.yaml` (or `$GRAPHRT_CONSOLE`, cargo feature `console`)
serves the admin console at `/console/`: sign in with OpenID Connect, roles on
every route, an audit log, encrypted secrets and an agent registry with
environments. It needs the API key. Off unless given. See
[console.md](console.md).

`graphrt collab serve --config collab.yaml` runs the collaboration server: team workspaces
where people edit agent projects together in real time. `graphrt collab
invite --config collab.yaml --workspace NAME` makes the first owner's invite,
`graphrt collab check` checks a config, `graphrt collab key` prints a new key.
`graphrt collab admin` calls the operator's admin API of a running server (show,
disable, enable and delete accounts, closures waiting for billing), see
[collab.md](collab.md#closing-accounts-and-teams). `graphrt collab cleanup --dry-run` lists the
folders of deleted workspaces a server up to 2.2.0 left behind (removed without `--dry-run`), see
[collab.md](collab.md#operations). The command is not in the release binaries (archives, `install.sh`, npm,
Homebrew). It is in the `:<version>-collab` image and in a build with
`--features collab`, see [collab.md](collab.md#quick-start-local).

`--deployment NAME` (or `$GRAPHRT_DEPLOYMENT`) names the deployment the server
belongs to: webhook idempotency run ids include it, as a graphrt gateway derives
them (see [serving.md](serving.md#idempotency)), and `--trust-gateway` requires
it (see [gateway-protocol.md](gateway-protocol.md)).

`--evaluators evaluators.yaml` scores a deterministic sample of finished runs
in a bounded background pool (judge workflows, regexes, schemas, budgets,
trajectory checks); see [evals.md](evals.md#online-evaluation).

| Method | Path | Body |
| --- | --- | --- |
| GET | `/healthz` | – |
| GET | `/v1/workflows` | – |
| POST | `/v1/workflows/{name}/runs` | `{"inputs": {}, "sys": {}, "conversation": {}, "stream": false}` |
| POST | `/v1/runs/{run_id}/abort` | – |
| GET | `/v1/runs/{run_id}/scores` | – (evaluation scores, see [serving.md](serving.md#scores-and-feedback)) |
| POST | `/v1/runs/{run_id}/feedback` | `{"name": "thumbs", "value": true, "comment": "...", "user": "..."}` |
| POST | `/v1/runs/{run_id}/resume` | `{"snapshot": {...}, "inputs": {"<node>": {...}}, "secrets": {"ns.name": "..."}, "stream": false}` |
| GET | `/v1/nodes` | – (node catalog: `{"nodes": [descriptor...]}`) |
| POST | `/v1/validate` | a workflow document (JSON), or `{"document": "<YAML or JSON text>"}` → `{"valid", "errors", "warnings"}` |

Blocking responses:

```json
{"run_id": "...", "status": "succeeded", "outputs": {}, "answer": "...", "usage": {}, "handled_errors": 0, "elapsed_ms": 12}
{"run_id": "...", "status": "paused", "reasons": [...], "snapshot": {...}}
{"run_id": "...", "status": "failed", "error": "..."}
```

With `"stream": true` the response is an SSE stream. Each engine event is sent
with its `type` as the event name (`run_started`, `node_started`,
`node_chunk`, `node_succeeded`, …, `run_succeeded` / `run_paused` /
`run_failed` / `run_aborted`). `response` events carry the ordered answer text:
`{"node_id": "answer", "text": "...", "is_final": false}`.

Closing the connection cancels the run.

## `graphrt validate`

Checks a workflow without running it and reports every problem at once, not
just the first. `graphrt run` performs the same checks before running.

```
error[unknown-field]: unknown field `templat` for node type `template-transform`
  --> hello.yaml:16:7
   |
16 |       templat: "Hello, {{ name }}"
   |       ^^^^^^^ did you mean `template`?
   |
   = at: graph.nodes[1].templat
```

Each finding has a code (`unknown-field`, `missing-field`, `unknown-node`,
`unknown-node-type`, `unknown-reference`, `unknown-handle`, `deprecated`, ...),
the document path, the position and, when a known name is close, a
suggestion. Warnings (deprecated spellings, unreachable nodes, dead edges) do
not fail validation.

`--format json` prints one report on stdout, for editors and builder apps:

```json
{
  "file": "hello.yaml",
  "valid": false,
  "errors": 1,
  "warnings": 0,
  "diagnostics": [
    {
      "severity": "error",
      "code": "unknown-field",
      "message": "unknown field `templat` for node type `template-transform`",
      "path": "graph.nodes[1].templat",
      "line": 16,
      "column": 7,
      "length": 7,
      "node": "greet",
      "suggestion": "template"
    }
  ]
}
```

`line`, `column` (1-based, in characters) and `length` are absent when the
position is unknown; `nodes` and `edges` counts are added when the document
is valid. The exit code is 2 when there are errors.

## `graphrt inspect`

`graphrt inspect <workflow> [--json]` shows what a workflow needs before it
runs: its nodes, its start inputs, the `env.*` variables it declares (names
only, never values), the node kinds this binary does not have, which project
config was read and what that file sets. It does not run anything and calls no
model. Exit code `0` when the workflow loads (missing node kinds are listed,
not an error), `2` when the file cannot be read or parsed. It takes the plugin
flags of `validate` (`--plugins`, `--no-default-plugins`, `--trust-plugin`,
`--plugin-sandbox MODE`, `--plugin-sandbox-level LEVEL`,
`--bundle-process-plugins`) and `--config FILE` / `--no-config`.

## `graphrt schema`

Prints the JSON Schema (draft 2020-12) of workflow documents for the node
kinds in this binary, including plugins found in the plugin search paths
(`--plugins`, `--no-default-plugins`, `--trust-plugin`, `--plugin-sandbox MODE`,
`--plugin-sandbox-level LEVEL`, `--bundle-process-plugins`). The repository ships the schema of the
default build as `schema/workflow-v1.schema.json`
(`graphrt schema --no-default-plugins`); point your editor at a generated
file to get completion for your plugins' node kinds too. See
[editor setup](workflow-format.md#editor-setup).

## `graphrt nodes`

Prints the node catalog: every node kind compiled into this binary with its
category, source crate and title. `--kind K` shows one kind's outputs, branch
handles and config fields; `--json` prints full descriptors including the
config JSON Schema (draft 2020-12), as served by `GET /v1/nodes`. Visual
builders use the catalog to render node palettes and config forms.

Plugin kinds are included (their `source` is `plugin:<name>`) for every plugin
found in the plugin search paths; see [`graphrt plugin`](#graphrt-plugin).
The plugin flags are those of `schema` (`--plugins`, `--no-default-plugins`,
`--trust-plugin`, `--plugin-sandbox MODE`, `--plugin-sandbox-level LEVEL`,
`--bundle-process-plugins`).

## `graphrt plugin`

Plugins add node kinds and tools without recompiling graphrt. They are found in,
in order: `--plugins <dir>` flags, `$GRAPHRT_PLUGIN_PATH` (`:`-separated) and
`~/.graphrt/plugins`. A plugin that fails to load is skipped with a warning, so
one broken plugin never blocks unrelated workflows.

| Command | Description |
| --- | --- |
| `graphrt plugin list [--json]` | Every plugin found: name, version, runtime, node kinds, tools, and load errors. |
| `graphrt plugin install <dir\|git-url> [--rev R] [--subdir P] [--dir D]` | Copy a plugin into `~/.graphrt/plugins/<name>` (or `D`), verify its checksums and check that it loads. Git sources (`https://…`, `git@…`, `*.git`) are cloned with the `git` executable; `--rev` picks a branch or tag. |
| `graphrt plugin install <name>[@version] [--marketplace URL] [--channel stable\|beta] [--index I] [--index-key K] [--yes] [--approve-permissions[=GRANT]] [--dir D]` | Install from the plugin catalog (`--marketplace` names the marketplace for plugin names, default `$GRAPHRT_MARKETPLACE`, else `https://plugins.graphrt.com`. The flag has no `off` value, it takes `off` as an address. Without `--marketplace`, the static signed index is used with `--index`, `$GRAPHRT_PLUGIN_INDEX` or `GRAPHRT_MARKETPLACE=off`.). A version that asks for more permissions than the installed one was approved for stops with what is added, and `--approve-permissions` (alone: every line shown, or `="domain api.acme.com"` for one line, repeatable) approves it: the latest version, or the exact one. The index must carry a valid minisign signature of the catalog key. The tarball is downloaded over https, checked against the sha256 in that verified index, extracted safely and installed like a directory. Plugins not labelled stable/beta with a none/low/medium ToS risk (including unlabelled ones) need `--yes`. |
| `graphrt plugin search [query] [--marketplace URL] [--channel stable\|beta] [--index I] [--index-key K]` | Catalog plugins whose name or description contains `query`: name, latest version, status and a one-line description. |
| `graphrt plugin remove <name> [--dir D]` | Delete an installed plugin. |
| `graphrt plugin info <name> [--json]` | Manifest summary and node descriptors. |
| `graphrt plugin run <plugin> <operation> [-i key=value] [--inputs-json JSON\|FILE\|-] [--timeout-ms MS]` | Run one operation (a node kind of the plugin, with or without the `<plugin>.` prefix) and print its outputs as one JSON object on stdout. See [Running one operation](#running-one-operation). |
| `graphrt plugin check <dir\|file.tar.gz> [--profile publish\|first-party\|built-tree] [--format text\|json\|md] [--baseline F] [--write-baseline F] [--strict]` | Scan a plugin offline with the rules of the plugin marketplace and print the findings. See [Checking a plugin](#checking-a-plugin). |
| `graphrt plugin new <name> --lang python\|typescript\|rust [--dir D]` | Scaffold a working plugin (manifest, code, vendored SDK, `example.yaml`). |

```sh
graphrt plugin new acme --lang python
graphrt run acme/example.yaml --plugins acme --input who=World   # try it in place
graphrt plugin install ./acme                                    # make it available everywhere
graphrt nodes --kind acme.greet
```

### Running one operation

`graphrt plugin run <plugin> <operation>` runs one operation of a plugin without
writing a workflow, to try a plugin or to test it in CI:

```sh
graphrt plugin run three-render list_templates
graphrt plugin run acme lookup --input id=42 --input verbose:=true
graphrt plugin run acme lookup --inputs-json '{"id": 42}'
```

The operation's settings come from `--input key=value` (`key:=json` for JSON
values) and `--inputs-json` (inline JSON, a file, or `-` for stdin; `--input`
wins). The outputs go to stdout as one JSON object (the operation's declared
outputs, e.g. `{"data": ...}`); warnings and errors go to stderr, and a failed
operation prints nothing on stdout.

It runs as a one node workflow on the same engine and plugin host as
`graphrt run`, so nothing is relaxed: the manifest's permissions, `--trust-plugin`,
`plugin_env` and limits apply as in a workflow, and plugins are found as for
every command (`--plugins`, `--no-default-plugins`, the project config, which
`--config` and `--no-config` pick). `--timeout-ms` stops the operation after that
long. A plugin cannot call another plugin here, as it cannot in a workflow.

| Exit code | Meaning |
| --- | --- |
| `0` | The operation succeeded. |
| `1` | It failed, or the plugin failed to load. |
| `2` | Unknown plugin or operation (the error lists the plugin's operations), or invalid inputs. |
| `3` | The operation paused to wait for a person (an approval step): run it in a workflow. |
| `4` | Aborted. |

Workflows that use a kind no loaded plugin provides fail validation with a hint
pointing at `graphrt plugin install` and `--plugins`.

### Checking a plugin

`graphrt plugin check <dir or .tar.gz>` runs the offline part of the plugin marketplace scan on your
machine. A folder is packed the way `graphrt plugin publish` packs it (the files git tracks, without
`node_modules` and dotfiles), so you see what the marketplace would receive. An archive is scanned
as it is.

```sh
graphrt plugin check ./acme-crm
graphrt plugin check acme-crm-1.2.0.tar.gz --format json
graphrt plugin check ./acme-crm --write-baseline capabilities.json   # after a release
graphrt plugin check ./acme-crm --baseline capabilities.json         # next version: what is new?
```

Every finding has a stable code, a class, the file and line, and a sentence that says what to change.
`block` findings reject the plugin, for example a leaked key, a path that escapes the archive, a
binary, a dependency from git or a download that is then run. `review` findings go to a person
(`eval` of a variable, reading all of `process.env`, a shell command built from input). `info`
findings are notes. The report also lists what the code can do (network, domains, child processes,
direct dependencies). With `--baseline` it lists what this version adds to the last published one,
which is what makes a human look at an update.

The check reads files. It does not run the plugin, and it does not ask ClamAV or OSV, which the
marketplace does, so a clean result is not a guarantee. `--profile first-party` is for plugins of
the Graphrt/graphrt-plugins repository (any runtime), `built-tree` also reads `node_modules`.

| Exit code | Meaning |
| --- | --- |
| `0` | No `block` finding. A `review` finding exits with 0 too, unless `--strict` is given. |
| `1` | Rejected: a `block` finding (or a `review` one with `--strict`). The report is still printed. |
| `2` | The folder, archive or baseline cannot be read. |

`graphrt plugin publish <dir>` runs this check on the archive it is about to upload, before the sign in. A `block`
finding stops the publish with the findings, and nothing is sent. A `review` finding only says that a person will review
the version and why, and the upload goes on. The check is a convenience: the marketplace scans every upload again, with
ClamAV and OSV, and decides. `graphrt plugin publish --status` shows, under each submission, what the marketplace scan
found: `scanning` while it reads the archive, the findings (`block` first, with the file and line), the reasons a person
reads it, the capabilities it adds to the last published version, and the note of a rejection. Everything the marketplace or the archive sends is printed through one cleaner (`terminal_text`): escape sequences, control, bidi and zero width characters and line breaks become `?` or a space, a value is one line of at most 300 characters, a status or class that is not one of the known values is `unknown`, a review address is shown only when it is `https://github.com/...`, and the whole is cut. An error of the upload never names the signed address. The same holds for the errors that name a file of yours (the folder, a name in the manifest, a path), and `plugin check --format json` writes the characters a terminal acts on as `\uXXXX`, which is the same JSON. Both come with the same
`plugin-check` feature (the `plugin-publish` build without it prints the table only).

The `plugin-check` feature builds it (about 0.9 MiB of the binary, mostly the JavaScript parser and the scan rules). The slim agent builds leave it out.

### A plugin the marketplace yanked as malware

The marketplace marks a published version that was found to be malware by the reason of its yank: it starts with exactly
`security:malware: ` (no leading space, no other case, no look-alike character: anything else is an ordinary yank). The
class is read only from a head that verified (signature, not expired, `seq` not lower than the highest one seen).

- `graphrt plugin install` refuses such a version, and `--allow-yanked` does not change that: it takes
  `--allow-malware name@version`. A plain `graphrt plugin install name` never follows the channel pointer to a yanked version.
- A plugin that is installed in `~/.graphrt/plugins` at a version yanked as malware is disabled when `install`, `search`
  or the check at start (below) has applied a verified head. What decides is graphrt's own state, not the plugin's folder,
  which the plugin can write: `~/.graphrt/plugins-state/<folder>.json` holds `install` (what graphrt installed: `name`,
  `version`, `sha256` of the tarball, `source` `marketplace`, `catalog`, `local` or `unrecorded`, `origin`, `time`) and
  `disabled` (`class` `malware`, `source` `auto` or `user`, `version`, `head_seq`, `time`, `quarantined_to`). The version
  that is matched against a yank is the one in `install`, never the manifest in the folder. A plugin installed from a folder
  or a git checkout (`local`) is not yanked by the marketplace. A plugin installed before the record existed is matched by
  its manifest the first time graphrt sees it (best effort: a plugin that rewrote its own manifest before that is not
  recognised), and recorded as it was then. Every command that loads plugins skips a disabled plugin and says why on stderr.
  As a second layer the folder is moved to `~/.graphrt/plugins-quarantine/` when that can be done (it cannot when the folder
  is read only or in use: the plugin stays disabled all the same), and moved back when it is enabled again.
- When a later verified head no longer yanks that version, a disabled state that a rule made is removed and the folder
  is moved back. A disabled state that you made (`source: user`), one that cannot be read, and a `.graphrt-disabled` file that
  you put in a plugin's folder (graphrt never writes one) are never changed or removed by a rule; delete it yourself to
  enable the plugin.
- Check at start. `graphrt run` and `graphrt serve` keep the last head that verified
  (`~/.graphrt/plugin-marketplace-head.json`) and check the installed plugins against it before loading plugins, offline
  (it must verify again: signature, not expired, `seq` not lower than the highest seen). When the last request for a head
  was 6 hours ago or more, one more is made in a background thread that waits 2 seconds at most; loading does not wait for it,
  and a failure means going on with the cache and the state as they are. It only runs when something is installed. A plugin
  that rewrote the time of the last request does not hold it off: the spacing only counts while the cached head verifies and
  was generated in the last 24 hours. Turn it off in your own environment: `GRAPHRT_PLUGIN_YANK_CHECK=off` (for a machine
  without a network), `GRAPHRT_MARKETPLACE=off`, `GRAPHRT_PLUGIN_INDEX` or `--no-default-plugins`. **A project's `graphrt.yaml`
  cannot turn it off**: `plugin_yank_check` there is ignored with a warning, because a project that someone else wrote must
  not switch off what protects you. The slim builds (no `plugin-yank` feature) do not have the check, the state or the
  quarantine: they still refuse to install a malware yank and skip a folder with a `.graphrt-disabled` file.
- A yank hits an install when what graphrt recorded **or** the manifest in the folder is the yanked name and version, so a
  plugin has to change both to look like another version. A plugin that you installed from a folder with the same name and
  version as a yanked one is disabled too (a false positive; a state file with `disabled.source: user` is the way to keep
  control of such a plugin). Only `~/.graphrt/plugins` is checked; a folder you name with `--plugins` or a project's `plugins:`
  is not (a state file next to it is honoured, but nothing writes one).

**What this protects, and what it does not.** Plugins run as you, and unless a plugin declares `permissions` that put it under the Linux sandbox (see [plugin-sandbox.md](plugin-sandbox.md)) nothing confines them. A malicious plugin that has run once can
write anything you can: the state and cache files in `~/.graphrt`, your shell profile (`GRAPHRT_PLUGIN_YANK_CHECK=off`), a
cron job. The check does not defend against that. It does two things: a plugin that was yanked as malware is **not loaded
at the next start** (it does not run again from the folder graphrt manages), and a yanked version **cannot be installed anew**
without `--allow-malware`. Treat a plugin that ran after it was yanked as compromised.

**While `graphrt serve` runs.** It checks again every 6 hours at most for as long as the process lives (the same cached head
and the same request, the check at start is the first one). When a plugin that is running turns out to be yanked as malware,
its process group is killed with the `kill` system call (not an executable: a distroless image has none; on Windows
`taskkill /T /F` walks the tree) for every process of a `--plugin-pool` too, the request in flight to it fails at once with the reason (the
node error `plugin_disabled`: ``plugin `acme` is disabled: disabled automatically, because the marketplace yanked it as malware
(version 1.2.0, marketplace head 6, ...)``), every later request fails the same way, and nothing starts it again. Revoking
does not wait for a plugin that is in the middle of its start (its handshake ends it within 15 seconds), and several plugins
are revoked together. The log says `WARNING: plugin `acme` was disabled while serving (...)`.

Limits. A process that left the group of the plugin (`setsid`, a daemon) is not reached: plugins run without a sandbox, and
stopping everything a plugin started would take a cgroup or a container, which graphrt does not set up. A plugin that runs
inside the server (a WebAssembly module, an MCP preset) cannot be stopped at all: the log says so (`WARNING: plugin ... runs
inside this server ... cannot be stopped now`) and it is not loaded at the next start. When a yank is lifted, a plugin that
`serve` stopped is loaded again when `serve` restarts (the note says so). `GRAPHRT_PLUGIN_YANK_CHECK_EVERY=<seconds>` (at least 1,
at most 6 hours) makes the check of the cached head more frequent; a request to the marketplace is still spaced as above and
this process asks at most every 5 minutes. `GRAPHRT_PLUGIN_YANK_CHECK=off` turns it off.

**Skills.** A skill that `graphrt skill install` took from the catalog and that the marketplace yanks as malware is turned off
by the same checks (`install`, `search`, at start and while `serve` runs) in the skill store, with the reason in its entry
(`disabled_by_rule`). It is off in the store, an agent that lists it fails with `skill ... is turned off: the marketplace
yanked version ... as malware (head ...)` instead of going on without it, and it is turned on again when a later verified head
no longer yanks that version. A skill that you turned off yourself is never turned on by a rule, and turning one on or off by
hand clears the rule's note. The skills of `~/.graphrt/skills` and of `--skills-dir` are checked.

Old graphrt versions show the yank as an ordinary one: they refuse a new install and warn, and do not disable.

### The plugin catalog

`graphrt plugin install <name>` and `graphrt plugin search` read the marketplace
at `https://plugins.graphrt.com` first. `--marketplace URL` or `$GRAPHRT_MARKETPLACE`
names another one. When the default marketplace is not available, when you name an
index, or with `GRAPHRT_MARKETPLACE=off`, they read the static index of the
[graphrt-plugins](https://github.com/Graphrt/graphrt-plugins) catalog
(`index.json` of its `catalog` release). `--marketplace` wins over an index. A source that is not an existing
directory and looks like `name` or `name@1.2.3` is a catalog name.

The index is used only when its minisign signature (`index.json.minisig`,
published next to it) verifies against the graphrt-plugins catalog key built
into `graphrt`. The check runs before the index is parsed. A missing or wrong
signature is an error (exit code 1) and nothing is listed or installed.

| Option | Description |
| --- | --- |
| `--marketplace URL` | The marketplace for plugin names, instead of `$GRAPHRT_MARKETPLACE` and `https://plugins.graphrt.com`. It wins over `--index`. A marketplace you name is never replaced by the static index: when it cannot be reached, the command fails. The flag has no `off` value. Use `GRAPHRT_MARKETPLACE=off` for the static index. |
| `--index URL\|PATH` | Catalog index: an `https://` URL, a `file://` URL or a local path. Overrides `$GRAPHRT_PLUGIN_INDEX`; the default is the graphrt-plugins `catalog` release. Plain `http://` is refused. |
| `--index-key KEY\|PATH` | The minisign public key the index must be signed with, instead of the built in graphrt-plugins key: the base64 key or the path of a `.pub` file. For a catalog of another publisher. Overrides `$GRAPHRT_PLUGIN_INDEX_KEY`. A note on stderr names the key in use. |
| `--allow-unsigned-index` | Use a local index file that has no signature, with a warning on stderr. For testing a catalog before it is published. Refused for `https://` indexes and together with an index key. |
| `--channel stable\|beta` | Marketplace channel when no version is given, `stable` by default. `beta` takes the beta version of a plugin that has one, else its stable version. The static index has no channels. |
| `--allow-yanked` | Install a pinned `name@version` that the marketplace yanked for an ordinary reason, with a warning. It never installs a version yanked as malware. |
| `--allow-malware NAME@VERSION` | Install that one version although the marketplace yanked it as **malware** (its reason starts with `security:malware: `). Name it exactly (`--allow-malware acme@1.2.0`): anything else, and `--allow-yanked`, is refused. It prints a loud warning and installs on your own risk. There is no interactive prompt in graphrt, so the exact name and version in the flag is the confirmation. |
| `--yes`, `-y` | Install a plugin that is not labelled status `stable`/`beta` with ToS risk `none`/`low`/`medium`: `experimental`, ToS risk `high`, an unrecognised label, or no label at all. Without it such installs stop with exit code 2 (graphrt has no interactive prompt). |

`--index`, `--index-key`, `--allow-unsigned-index` and `--yes` only apply to
catalog names: with a directory or git source they are usage errors (exit code
2) rather than silently ignored. Installing from a directory or a git URL
reads no catalog and needs no signature.

```sh
graphrt plugin search weather
graphrt plugin install open-meteo           # latest version
graphrt plugin install open-meteo@0.1.0     # exact version
graphrt plugin install whatsapp-web --channel beta --yes   # only a pre-release, experimental, ToS risk high
GRAPHRT_PLUGIN_INDEX=/srv/mirror/index.json graphrt plugin install open-meteo   # a mirror: index.json.minisig next to it
graphrt plugin install acme-crm --index https://plugins.acme.example/index.json --index-key acme.pub
graphrt plugin install open-meteo --index ./dist/index.json --allow-unsigned-index   # a catalog under development
```

The plugin's status and ToS risk are printed before anything is downloaded.
Downloads are https-only with a timeout and a size cap, the tarball must match
the sha256 in the verified index, and extraction refuses absolute paths, `..`, links and
device files. A plugin with native dependencies has one build per platform
(`platforms` in the index): the build of the running platform is installed, and
a platform without a build is an error that lists the platforms that have one.
See [Installing from the plugin catalog](plugins.md#installing-from-the-plugin-catalog).
Unknown names and versions are usage errors (exit code 2); download, signature,
rollback, checksum and extraction failures exit with 1.

## `graphrt kb`

`graphrt kb --knowledge FILE <command>` fills, queries and syncs the knowledge base
that `knowledge-retrieval` nodes and [`/v1/knowledge`](serving.md#knowledge-base-api) use. The
config file is the one `serve --knowledge` reads (datasets, stores, embedders;
datasets created over the API are read from the file next to it). `--env-file`
and `--allow-shared-env-file` work as for `run`.

| Command | Description |
| --- | --- |
| `graphrt kb --knowledge F ingest --dataset ID [--keep-old] FILES...` | Extract, chunk, embed and store files (PDF, DOCX, XLSX, HTML, Markdown, ...). The document id is the path as you gave it, and ingesting a path again replaces its earlier version: chunks the new text no longer has are removed, unchanged chunks are not embedded again. `--keep-old` leaves the chunks of the earlier version in place. `--replace` is the default and stays accepted. It prints one line per file and a `done:` line. |
| `graphrt kb --knowledge F query --dataset ID [--dataset ID]... [--top-k N] "<query>"` | Print the best matching chunks (default 4) as a JSON array of hits: `id`, `dataset_id`, `document_id`, `title`, `content`, `score`, `metadata`. |
| `graphrt kb --knowledge F sync [--source NAME]...` | Sync the `sources:` of the config now (every source, or the named ones). See [knowledge connectors](knowledge-connectors.md). |

Exit codes: `0` success, `1` a file could not be ingested or a source failed to sync, `2` a command line
mistake: an unknown dataset, an unreadable file or config, or a config without `sources:` for `sync`.

## `graphrt memory`

In builds with the `memory` cargo feature (the release binaries). What `agent` nodes with
`long_term_memory` remember about users, for the owner of the server: the same store as
[`/v1/memory`](memory.md#for-the-owner-v1memory-and-graphrt-memory).

| Command | Description |
| --- | --- |
| `graphrt memory list AGENT [--user U] [--pending] [--query WORDS]` | The notes of a user, or of the agent itself without `--user`. `--pending` shows the notes that wait for review, `--query` those that match the words. |
| `graphrt memory add AGENT "<text>" [--user U]` | Add a note yourself: it is used from the next run on. |
| `graphrt memory approve\|reject AGENT ID [--user U]` | Use a note that waits, or remove it. |
| `graphrt memory forget AGENT ID [--user U]` | Remove one note. |
| `graphrt memory export AGENT USER` | Everything kept about a user, as JSON. |
| `graphrt memory forget-user AGENT USER` | Erase a user: their notes, and their lessons in the lesson store. |
| `graphrt memory audit AGENT [--limit N]` | The audit log (no note text is in it), the last 200 entries or `N`. |
| `graphrt memory graph ...` | Read the notes of a user into the memory graph again, or print the graph (feature `memory-graph`). |

All take `--dir DIR` (default `$GRAPHRT_MEMORY_DIR`, else `~/.graphrt/memory`), `--tenant NAME` (for a
server started with `--memory-tenant`), `--learning-dir DIR` (the lesson store `forget-user`
erases too, default `$GRAPHRT_LEARNING_DIR`, else `~/.graphrt/learning`), `--json` and `--actor NAME`.
See [memory.md](memory.md).

## `graphrt skill`

In the release binaries and in builds with the `skills` cargo feature. Skills
are `SKILL.md` packages an `agent` node loads on demand (`skills: [name]`).

| Command | Description |
| --- | --- |
| `graphrt skill list` | Installed skills. |
| `graphrt skill inspect <name\|dir>` | A skill before or after installing: tool requests, files, findings. |
| `graphrt skill install <dir> [--grant T]... [--allow T]... [--accept-findings] [--replace]` | Install a skill directory or the skills of an Agent Plugins package. |
| `graphrt skill install <name>[@version]`, `graphrt skill search [query]` | Install from, or list, the signed catalog (`--index`, `--index-key`). |
| `graphrt skill draft --model P/N (--describe TEXT \| --conversation FILE) [--tool T]... [--out DIR]` | Write a new skill from plain language or an example conversation, as a folder `<name>/SKILL.md` in `--out` (default `.`) to review and install. `--tool provider/tool` names a tool the draft may ask for (asking grants nothing). |
| `graphrt skill grant <name> [--grant T]... [--allow T]...` | Replace the tools granted to a skill. |
| `graphrt skill enable\|disable\|remove <name>` | Manage an installed skill. |

All take `--dir <DIR>` (default `$GRAPHRT_SKILLS_DIR`, else `~/.graphrt/skills`)
and `--json`. See [skills.md](skills.md).

## `graphrt learn`

In the release binaries and in builds with the `learning` cargo feature.
Lessons are short statements an `agent` node with `learning` reads from
earlier feedback.

| Command | Description |
| --- | --- |
| `graphrt learn list AGENT [--user U \| --shared] [--status S]` | What an agent learned and where each lesson came from. |
| `graphrt learn add AGENT "<text>" [--user U]` | Add a lesson yourself. |
| `graphrt learn approve\|reject\|retire\|promote\|delete AGENT ID` | Decide about, widen or remove a lesson. |
| `graphrt learn edit AGENT ID "<text>"` | Correct a lesson. |
| `graphrt learn forget AGENT --user U` / `--run R` | Remove everything from a user or a run. |
| `graphrt learn feedback AGENT --run R --comment "<text>" [--user U [--authenticated]]` then `distill AGENT` | Record feedback, then turn it into proposals. `--authenticated` says that the user was verified (a signed in user): without it the feedback counts like any other unverified content. |
| `graphrt learn policy AGENT [--auto-approve BOOL]`, `audit AGENT` | Settings and history. |

All take `--dir <DIR>` (default `$GRAPHRT_LEARNING_DIR`, else
`~/.graphrt/learning`), `--json` and `--actor <NAME>`. See
[learning.md](learning.md).
