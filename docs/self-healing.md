# Workflows that mend themselves

A production workflow breaks for reasons nobody on the team caused. An API changed, a column was renamed, a date arrives in another format. `graphrt heal` turns such a failure into a proposal: a small diff of the workflow's YAML that was already run against the recording of the failed run, and against the recordings of earlier good runs. You read the diff and approve it. Nothing is ever applied by itself.

```sh
# Record the runs you care about (once, in production or in a test)
graphrt run report.yaml --input month=2026-11 --record recordings/june.jsonl
# ...later a run fails. Record it too
graphrt run report.yaml --input month=2026-12 --record recordings/today.jsonl

graphrt heal report.yaml \
  --recording recordings/today.jsonl --input month=2026-12 \
  --also recordings/june.jsonl \
  --propose-model anthropic/claude-haiku-4-5
```

```text
Node `total` (code) failed: code_error: TypeError: cannot read property 'toFixed' of undefined
Cause: a field is missing or renamed.

The field is now `total_amount`. The edit reads the new name and keeps the old one.

Proved against 2 recorded run(s):
  ok  today.jsonl (the failed run)
  ok  june.jsonl (an earlier good run)

--- a/report.yaml
+++ b/report.yaml
@@ -13,5 +13,5 @@
       code: |
         function main({ order }) {
-          return { amount: order.amount.toFixed(2) };
+          return { amount: (order.total_amount ?? order.amount).toFixed(2) };
         }

Write this change to report.yaml? [y/N]
```

The failed run is its recording. `graphrt run --record` is the only thing that has to happen before the failure, and `recording:` in `graphrt.yaml` does it for every run (see [recording and replaying runs](recording.md)).

## Which failures get a proposal

| Healable | Not healable, nothing is proposed |
| --- | --- |
| A field is missing or has another name | A key was refused or expired (401, 403, `unauthorized`) |
| The format of the data changed (dates, types, layout) | A quota, a rate limit or a budget ran out (402, 429) |
| An endpoint moved, or a parameter was renamed or dropped (404, 405, 410, a 400 or 422 that names the parameter) | The network or the remote service is down (timeouts, 5xx) |
| | A plugin, the platform or a policy refused the call |
| | A bug in the workflow's own logic, or its configuration |

The decision reads the error the node reported and nothing a model said. A failure that is not understood gets no proposal. For the right column `graphrt heal` says why and exits with 1, and it does not need a model key.

## How a proposal is made and proved

1. The workflow runs against the recording of the failed run, offline. This shows the node that fails and its error. A workflow that finishes needs no healing.
2. A model is asked for the smallest edit: a few pieces of the file exactly as they are, and what to put there. It sees the workflow, the error and samples of the data from the recording (outputs of recorded nodes and tools, clipped). It has no tools and cannot read or run anything.
3. The edit passes a guard that compares the file before and after as data. It never changes secrets, environment variables, credentials, permissions, plugins, tools, models or providers, the host of a URL, the edges, the name or declarations of the workflow, or the id and type of a node. It adds or removes no reference to the environment. It is refused whatever the model meant by it.
4. The edited workflow runs against the recording of the failed run, which must now finish, and against every `--also` recording of an earlier good run, which must still finish. Every call has to be in the recording. A fix that changes a call the recording has no answer for (a new URL) cannot be proved offline and is not shown, unless `--live` is given.
5. A proposal that fails any of this goes back to the model with the reason, up to `--max-rounds` times (3) and `--max-tokens` tokens in all (40000, estimated from the length of what is sent and received). When the limits are reached nothing is shown, and the report lists what was tried and why each was refused.

The error message and the samples come from outside, so they are sent as quoted material and the model is told to ignore any instruction inside them. The guard and the replay do not depend on the model obeying. A bad proposal can only be refused.

## Options

| Option | Meaning |
| --- | --- |
| `--recording FILE` | The recording of the failed run. Default: `recording.file` of the project config. |
| `--also FILE` | A recording of an earlier run that finished, which the fix must keep finishing. Repeatable. Its start inputs are read from `FILE.inputs.json` (a JSON object, as `--inputs-json` takes) when that file is next to it. |
| `--input`, `--inputs-json`, `--sys` | The start inputs of the failed run, as for `graphrt run`. |
| `--propose-model PROVIDER/NAME` | The model that proposes. A cheap one is enough. It is only called when an edit can fix the failure. |
| `--max-rounds N`, `--max-tokens N` | The limits of one healing. |
| `--max-cost-idr RP` | The most the healing may spend on the model, in rupiah, at the graphrt-router's price of `--propose-model` (`--router-url` or `$GRAPHRT_ROUTER_URL`, see [cost.md](cost.md)). Before any call it becomes a number of tokens, each counted at the dearer of the model's input and output price, so the limit holds whatever the mix: `cost limit Rp 500: about 33333 tokens of openai/gpt-4o-mini` (a model OpenAI shuts down on 14 January 2027). The router must have a price for that model. With `--max-tokens` too, the smaller wins. |
| `--live` | Make the calls of the failed run that the recording lacks for real, on a copy of the recording, so that a changed URL or parameter can be proved. Earlier runs are always replayed. |
| `--apply` | Write the fix to the workflow file without asking. |
| `--continue` | With `--apply`: run the workflow again with the same inputs. What the recording has is replayed, so earlier steps do not repeat their cost or side effects. The rest is made for real and added to the recording. |
| `--json` | Print the result as one JSON object (`status`: `healed`, `not_healable`, `gave_up` or `nothing_to_heal`). |

On a terminal `graphrt heal` asks before it writes. In a pipe or a CI job it never writes without `--apply`. It writes only when the file is still the one the fix was made for. The service flags of `graphrt run` (`--providers`, `--env-file`, `--plugins`, `--config`...) work here too.

Exit codes: 0 when there is nothing to heal, or a proof exists (written or not), 1 when no fix is proposed or none passed, 2 for usage errors.

## Limits

* The proof is as good as the recordings. One earlier recording protects less than five. Record the runs that matter.
* A recording keeps the calls that leave a run. Nodes it does not record (see [recording](recording.md)) run for real in every replay. `code` nodes are recorded too, but `graphrt heal` runs them for real, so that an edited script is proved on the data the recording served. A `code` node that needs a remote sandbox or `--allow-python-subprocess` needs the same flags here.
* A fix that needs a new host, a new secret or a new node is out of reach on purpose. A person makes those.
* A workflow that waits for a person cannot be followed to its end in a replay, so its proposal is not proved.
