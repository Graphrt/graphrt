# Recording and replaying runs

A test of a workflow or an agent costs money and time when every run calls real
models, tools and services. `graphrt run --record` keeps every call that leaves
a run in one file. `graphrt run --replay` serves the calls from that file: the
same answers, no network, no cost, and the same result every time.

```sh
# Once, against the real services
graphrt run support.yaml --input question="Where is order 123?" --record recordings/order-123.jsonl

# Any time later, in CI, on a laptop without keys, offline
graphrt run support.yaml --input question="Where is order 123?" --replay recordings/order-123.jsonl
```

The recording is a text file. Commit it next to the workflow and review it like
a test fixture.

## What is recorded

| Kind | What it is | Matched on |
| --- | --- | --- |
| `model` | A call to a model provider from an `llm`, `agent`, `question-classifier`, `parameter-extractor` or judge node, with every streamed chunk and the token usage. | The provider and the whole request (model, messages, tools, parameters). |
| `tool` | A tool call from an `agent` or `tool` node, to a plugin, an MCP server or a native tool. | The tool and its arguments. |
| `tools` | The list of tools a provider offers, which agents send to the model. | The provider. |
| `node` | A node that calls out on its own: `http-request`, `knowledge-retrieval`, `code`, `document-extractor` and every node a plugin adds, including the WebAssembly plugins of a `.grt` bundle. | The node type, its configuration and the values it reads from the run. |
| `embedding` | A call to an embedding model from `knowledge-index`, or from long term memory (`--memory-embedder`). | The embedder, its model and the texts. |

Image generation is a `tool` call (`image/generate`), so it is recorded with the
tools. A replay needs no key for `--image-model`.

A node recorded whole answers from the recording, and what it calls inside is
part of its answer. A replay of `knowledge-retrieval` needs no vector store, no
embedder and no reranker, and a replay of `code` needs no sandbox. The embedding
calls of `knowledge-index` are recorded on their own, because that node also
writes to the store, which a replay does for real with the recorded vectors.

A file is told apart by its reference (`workspace:uploads/a.pdf`, a data URL),
not by its bytes. `document-extractor` replays the text it extracted from the
file with that reference, so record again after a file changed under the same
name.

A replay serves the answer of a call and does not do it again. A tool that
wrote a file or sent a message in the recorded run does nothing in the replay.

## Modes

| Flag | Mode | What happens |
| --- | --- | --- |
| `--record FILE` | `record` | Every call is made for real and written to a new file. An existing file is replaced. |
| `--replay FILE` | `replay` | Every call is served from the file. A call the file does not have fails the run. |
| `--replay FILE --record-missing` | `auto` | Calls the file has are served. The others are made for real and added to the file. |

The same choice in the project config (`graphrt.yaml`), so `graphrt run
workflow.yaml` needs no flags:

```yaml
recording:
  file: recordings/{workflow}.jsonl   # {workflow} is the workflow file's name without its extension
  mode: replay                        # record | replay | auto
  redact: [email]
  ignore: [request_id]
```

A flag wins over the project config. A replay needs no model keys, no MCP
server and no network. Providers the recording has calls of but the run does
not have are stood in for by the recording.

The run prints what it did on stderr, for example `recording: replayed 5
call(s) from recordings/order-123.jsonl`, and lists recorded calls the run
never asked for. These usually mean the workflow changed.

## Serving and evals

`graphrt serve` and `graphrt eval` take the same flags as `graphrt run`:
`--record`, `--replay`, `--record-missing`, `--redact` and `--ignore`. All the
runs of the server or of the eval share one file.

```sh
graphrt eval support.eval.yaml --record recordings/support.jsonl
graphrt eval support.eval.yaml --replay recordings/support.jsonl     # in CI, no keys, no cost
graphrt serve workflows/ --replay recordings/demo.jsonl              # a demo that works offline
```

Equal calls are interchangeable, so tests that run at the same time (`-j`) or
runs that arrive together take the recorded answers in the order they ask. A
call that two runs make with the same input gets the same answer. `graphrt
serve` reads the `recording:` block of `graphrt.yaml` too, and `{workflow}` is
the name of the served file or folder. `graphrt eval` does not read the project
config. A test whose calls are not in the recording fails with the message of
the miss, and the eval exits with 1 even when the gate passed. `graphrt serve`
prints the summary of the recording when it stops.

## Reading a recording

```sh
graphrt recording show recordings/order-123.jsonl
graphrt recording diff recordings/gpt.jsonl recordings/claude.jsonl
```

`show` sums up each node: its calls, the models, the tokens and the time. The
time is how long the calls took when they were made for real. `--json` prints
the same as JSON.

```text
recordings/order-123.jsonl: 5 call(s), written by graphrt 0.13.0
total: 210/45 tokens (in/out), 1.9 s

lookup
  calls:  node x1
  called: node http-request
  time:   120 ms

agent
  calls:  model x2, tool x1, tools x1
  models: openai/gpt-6-luna
  called: tool orders/search_orders, tools orders
  tokens: 210/45 (in/out)
  time:   1.8 s
```

`diff A B` compares two recordings of the same workflow node by node, for
example two models or two versions of the workflow. For each node it says
whether it is the same, then what differs: the calls, the models, the tokens,
the time, and for each call that differs the fields of its input and the answer.
Timestamps, UUIDs and ids that do not matter are not differences, tokens and
time are shown but do not count. The calls of a node are matched by their
position. `--json` prints the comparison as JSON. The exit code is 0, or 1 when
the recordings differ with `--exit-code`, like `diff`.

## When a call is not in the recording

A replay never calls the real thing. A call without a match fails with the node
and the difference to the closest recorded call:

```text
error: run failed: model_config: configuration error: replay: no recorded model call for node `agent` (openai) in `support.jsonl`.
Closest recorded call: #3 of node `agent`. It differs at:
  - messages.0.content.0.text: recorded "You are an order desk assistant.", now "You are a pirate."
Record it again with `--record support.jsonl`, or add the missing calls with `--replay support.jsonl --record-missing`.
```

The run exits with 1. This holds even when a node swallowed the error. An agent
hands a failed tool call back to its model and goes on, so the run also fails
at its end with the first calls that were missing.

## How calls are matched

A call is matched on a key made from its kind, its target and its canonical
input. The canonical input is the recorded input with these changes:

* Object keys are sorted, so their order does not matter.
* UUIDs and dates or timestamps inside text become placeholders. The time a
  caller passes in a prompt, or a random id in an HTTP answer that reaches a
  prompt, does not change the key.
* The ids of the model's tool calls (`tool_call_id`, `tool_calls[].id`) are
  ignored.
* `sys.run_id`, `sys.workflow_dir`, `sys.run_dir` and the output token budget
  of a model call are ignored.
* Fields you name with `--ignore` or `ignore:` are ignored.

Everything else counts. A changed prompt, an extra message or another argument
is a different call. Each recorded call is served once. When a workflow makes
the same call twice, the recording needs it twice, and the answers come back in
the order they were recorded. A call made by the node that recorded it wins
over an equal call of another node.

Ignored fields are still stored in the file. They are only left out of the
comparison. `--ignore model` makes a replay serve the recorded answers whatever
model the workflow asks for.

A field is a name (`request_id`, any depth) or a dotted path over the recorded
JSON (`messages.0.content`, `*` for any one segment, `**.name` for a name at
any depth).

## What is kept out of the file

Recorded text is scrubbed before it is written, and the same scrubbing applies
when a replay compares, so a replay matches without the secrets.

* Fields named `authorization`, `proxy_authorization`, `cookie`, `set_cookie`,
  `x_api_key`, `api_key`, `password`, `secret`, `token`, `private_key`, or
  ending in `_token`, `_secret`, `_password` or `_api_key` (case and `-` or `_`
  do not matter) at any depth, in inputs and in outputs.
* `Authorization: ...` style header lines in text, `Bearer` and `Basic`
  credentials, and `?api_key=` style parameters of URLs.
* Every value of 8 characters or more that the host knows is secret: the
  variables of the env file or the process environment whose names contain
  `KEY`, `TOKEN`, `SECRET`, `PASSWORD` or `CREDENTIAL`, wherever they appear in
  a text. A shorter value stays in the text, unless another rule in this list
  removes it.
* Values of type `secret` are written as their mask. The secrets of a
  `tool_context` are not part of a recorded call at all.
* Fields you name with `--redact` or `redact:`. Redacted fields are replaced by
  `[redacted]`, so a replay cannot tell two values of them apart.

The file still holds the prompts and the answers. Do not record prompts that
carry data you may not keep. A tool that returns a token a later call needs
(a login) replays the placeholder, so redact it only when the later call does
not depend on it, or record that workflow with `--ignore`.

The file is created readable by its owner only.

## File format

Version 1. A recording is a JSON Lines file. Lines are only appended, so a
recording survives a run that was killed, and a pull request shows what
changed.

```text
{"graphrt_recording":1,"created_by":"graphrt 0.12.1"}
{"seq":1,"kind":"node","node":"lookup","target":"http-request","input":{...},"output":{...}}
{"seq":2,"kind":"tools","target":"orders","input":{},"output":{"tools":[...]}}
{"seq":3,"kind":"model","node":"agent","target":"openai","input":{...},"output":{"deltas":[...]}}
{"seq":4,"kind":"tool","node":"agent","target":"orders/search_orders","input":{"arguments":{"order_id":"123"}},"output":{"text":"order 123: shipped","is_error":false}}
```

The first line is the header: `graphrt_recording` is the format version and
`created_by` tells people which program wrote the file. Every other line is one
call:

| Field | Meaning |
| --- | --- |
| `seq` | Position in the file, from 1. Optional in a file written by hand. |
| `kind` | `model`, `tool`, `tools`, `node` or `embedding`. |
| `node` | The workflow node that made the call. Absent when it is not known (a call from a task a node started itself). |
| `target` | What was called. `model`: the provider name. `tool`: `provider/tool`. `tools`: the provider. `node`: the node type. |
| `input` | The call, credentials removed. |
| `output` | What came back. |
| `error` | A node call that failed, instead of `output`: `{"kind", "message", "retryable", "retry_after_ms"}`. |
| `ms` | How long the call took when it was made for real, in milliseconds. A replay does not compare it. Optional. |

Inputs and outputs by kind:

| Kind | `input` | `output` |
| --- | --- | --- |
| `model` | A chat request: `model`, `messages`, `tools`, `temperature` and so on, as `graphrt_llm::ChatRequest` serializes. | `{"deltas": [...]}`. Each delta is `{"text": "..."}`, `{"reasoning": "..."}`, `{"tool_call": {"index", "id", "name", "arguments"}}`, `{"usage": {...}}`, `{"finish": "stop"}`, `{"provider_state": ...}` or `{"warning": "..."}`, in the order they streamed. |
| `tool` | `{"arguments": {...}}` | `{"text", "data", "is_error", "images", "cost_micros", "error_type"}`. Fields that are empty are left out. |
| `tools` | `{}` | `{"tools": [{"name", "description", "parameters", "effects"}]}` |
| `node` | `{"type", "config", "inputs"}`. `inputs` holds the values the node reads from the run, by namespace and name (`{"start": {"question": "..."}}`). | `{"outputs": {...}, "branch", "writes": [{"selector": [...], "value"}], "usage", "metadata"}` |
| `embedding` | `{"model", "texts": [...]}` for documents, `{"model", "text"}` for a search query. `target` is the name of the embedder in the knowledge config (`openai/MODEL` or `local` for `--memory-embedder`). | `{"vectors": [[...]], "tokens"}`. Each number is the shortest text that reads back as the same `f32`. `tokens` is what the provider counted, or null. |

New fields may be added to version 1. A program that reads recordings ignores
fields it does not know. A change that removes or renames a field raises
`graphrt_recording`, and `graphrt` refuses a version it does not read.

## For other programs

A program that reads recordings (a workflow builder that learns from an example
run, a router that tests a cheaper model) needs no `graphrt` code. Read the
file line by line as JSON.

**Read a recording.**

```sh
jq -c 'select(.kind == "model") | {seq, node, model: .input.model}' recordings/order-123.jsonl
```

In Rust, `graphrt_record::Recording::load(path)` returns the header and the
entries. The model requests deserialize as `graphrt_llm::ChatRequest` and the
deltas as `graphrt_llm::replay::CassetteDelta`.

**Write a recording by hand.** A header line and the entries are enough. `seq`
and `node` may be left out. A builder that has an example of a good run can
write the model, tool and node calls it expects and run the workflow with
`--replay` to see how it behaves, with no model involved. Inputs are matched
as described above, so write them as the workflow would send them.

**Replay with a different model.** The model name is `input.model` of every
`model` call. To see how another model handles the same run, copy the recording
(a run in `auto` mode appends to its file) and run:

```sh
cp recordings/order-123.jsonl /tmp/try.jsonl
graphrt run support.yaml --model openai/gpt-5.4-mini --input question="..." \
  --replay /tmp/try.jsonl --record-missing
```

The new model's calls are not in the recording, so they are made for real and
added. Tool and HTTP calls are served while their arguments stay the same. When
the new model asks for something else, that call is made for real too, and
shows in the summary. To serve the recorded answers whatever model is asked
for, add `--ignore model`.

**Check the outcome.** `graphrt run` exits with 0 when the run succeeded and
every call was served or made, 1 when the run failed or a call was missing, and
2 for a recording that does not exist or is not valid. `-o json` gives the
result of the run as one JSON object and `-o events` every event, as for any
run. The summary of the recording is on stderr.

**Version.** Check `graphrt_recording` of the first line before reading
anything else.
