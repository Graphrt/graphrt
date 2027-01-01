# What a run costs, and where a cheaper model will do

`graphrt estimate` shows the cost of a run before it runs. `graphrt savings` finds the model nodes
that a cheaper model serves just as well. Both use a [graphrt-router](https://github.com/Graphrt/graphrt-router)
(`docs/savings.md` there) for the prices and the comparison: the router's price table is what
Graphrt credit is sold at.

```sh
export GRAPHRT_ROUTER_URL=https://router.example.com
export GRAPHRT_ROUTER_TOKEN=...            # read from the environment, never from a flag
```

`--router-url URL` does the same as `$GRAPHRT_ROUTER_URL`. Nothing here holds credit or calls a
model by itself.

With a recording, `estimate` (also `run --estimate --replay`) and `savings` send the whole recording
file to that router: the prompts, the answers, what the tools gave back and the text of documents.
`savings --yes` also sends the recording of each candidate it tried, and `--judge` sends the prompts
the router wrote from each doubtful pair of answers to the judge model through the router, then the
recordings once more with the verdicts. Without a recording `estimate` sends, per model node, the
node id, the model, the length of the prompt's literal text, its `max_tokens` and how often it may
be called. When a recording is written only credentials are taken out (fields such as
`authorization`, `token` or `password`, `Bearer` and `Basic` credentials, `?api_key=` parameters,
the values of secret environment variables of 8 characters or more and the fields you name with
`--redact`, see [recording.md](recording.md#what-is-kept-out-of-the-file)), and everything else
stays in.

`savings --yes` does not know a `--redact` or `--ignore` you gave on the command line when you
recorded. A tool or data call that holds such a field is then made again for real, and a redacted
value you pass again with `--input` is written to the candidate's recording in the clear and sent
to the router. Before the test, name the fields in the `recording:` block of the `graphrt.yaml`
next to the workflow, which the test does read:

```yaml
recording:
  file: recordings/{workflow}.jsonl   # required
  redact: [email]                     # a field name, at any depth
```

The block applies to every other `graphrt run` of the project too, and replays from `file` unless
you set another `mode` (see [recording.md](recording.md#modes)). Run with `--no-config` when you do
not want that.

## `graphrt estimate`

```sh
graphrt estimate support.yaml                              # from the workflow's model nodes
graphrt estimate support.yaml --recording order-123.jsonl  # from the tokens a real run used
graphrt run support.yaml --replay order-123.jsonl --estimate   # the same, in the place of the run
```

```text
estimated cost of support.yaml, from the tokens of the recording
  extract              gpt-4o-mini                Rp 20 - Rp 120 (expected Rp 45; $0.0012 - $0.0072)
total: Rp 20 - Rp 120 (expected Rp 45; $0.0012 - $0.0072)
```

The samples on this page show gpt-4o-mini (which OpenAI shuts down on 14 January 2027) and gpt-5.4
only as an illustration. The router prices only the models in its own table, and neither the table
that ships with graphrt-router now nor the one of the hosted router has a model of OpenAI's own API.
One model without a price stops the command with `model_not_priced`, before anything is spent. On
your own router, add the model with its price to `models` in the routing file. For `estimate` you
can also pass `--model claude-haiku-5-5` to see what the run would cost on a model the router knows.

Rupiah and dollars, each as `low - high` with the middle guess. `--json` prints the router's answer.
`--model PROVIDER/NAME` prices every call as if that model made it.

- **With a recording** (`--recording`, or `--replay` with `run --estimate`) the figure comes from
  the tokens each model call really used. This is the figure to trust.
- **Without one** it comes from the document: the literal text of each model node's prompt
  (variables are not expanded, so their size is not counted), its `max_tokens` (1024 when unset)
  and, for an `agent`, `max_iterations` calls (10 when unset). It is a rough upper side figure.
  A node whose model is a variable cannot be priced and is listed.

It is an estimate at the router's price table. The charge follows billing's price book and the
provider's usage report, so the real cost can differ. The table has one price per model, while long
prompts cost more: a call with more than 100,000 prompt tokens on Claude Haiku 5.5 can cost up to 5
times the estimate, and one with more than 200,000 on Gemini 3.1 Pro up to 2 times.

`graphrt run --estimate` prints the same and does **not** run the workflow.

## `graphrt savings`

```sh
graphrt savings support.yaml --recording order-123.jsonl            # the plan, nothing runs
graphrt savings support.yaml --recording order-123.jsonl --yes -i question="Where is order 123?"
```

1. **The plan** (always shown first): the cheaper models worth trying, how many model calls each
   would answer, what the test costs (low to high) and what each would save if its answers are as
   good. Candidates are picked while the **high end** of the test cost stays within
   `--max-test-cost-idr` (Rp 5,000 by default) and `--max-candidates` (3 by default). `--candidate
   MODEL` limits the choice. Without `--yes` nothing else happens.
2. **The test** (`--yes`): for each selected candidate, a copy of the recording is replayed with
   that model (`graphrt run ... --model PROVIDER/MODEL --replay COPY --record-missing`). Tool and
   data calls are served from the recording, only the model nodes call the candidate, and the new
   calls are added to the copy. Your recording is not changed. The candidate is reached through the
   provider of the first model call in the recording; `--provider NAME` names another one, for
   example a provider that points at the router to try models of other vendors. `--input`,
   `--inputs-json`, `--providers`, `--env-file` and `--mcp` are passed to the run as for `graphrt
   run`.
3. **The advice**: the router compares each candidate's answers with the recorded ones, with no
   model (tool calls, numbers, JSON structure, names and wording), and answers per node:

```text
switch move node extract from gpt-5.4 to gpt-4o-mini: saves Rp 50 per run, same quality on the recorded run
         gpt-4o-mini: equivalent
         routing rule: task hint `extract` -> tier `lite` (see --json for the config patch)
keep   keep node write on gpt-5.4: the answers could not be proven the same without a judge
all switches together save Rp 50 per run, on this recording
```

`uncertain` (an answer that only a person or a judge could rate) is never turned into a switch,
unless a judge settles it (below).
`--json` prints the plan and the advice, including the routing-config patch that sends a task hint to
a tier, to publish like any routing change.

**The test spends real money on the candidates** (the plan says how much, at most) and runs real
tool calls when a candidate asks for a tool call the recording does not have (a different
argument). Use it on workflows whose tools are safe to repeat, or whose recording has the calls
the candidates will make. A switch is a statement about the recorded run: try it on more than one
recording before moving a node that matters.

## Settling doubtful answers with a judge

When the local check cannot tell if an answer is the same (it kept the numbers and most names but is
worded differently), `savings` shows what judging those pairs would cost, before any call:

```text
2 answer(s) the local check could not decide; judging them with gpt-4o-mini costs Rp 1 - Rp 4 (expected Rp 2; ...), limit Rp 500
not judged: add --judge to settle them with that model
```

`--judge` sends them to a cheap model, through the router, so your own credit pays. Only those pairs
are judged, at most ten and at most `--max-judge-cost-idr` (Rp 500 by default) at the high end of the
cost; the rest stay undecided. `--judge-model MODEL` picks another model than the router's lite one.
Each call has a small output limit and a temperature of 0. Do not name Claude 4.7 or later (Haiku
5.5 included) as the judge. These models take no temperature, so the hosted router leaves it out and
the verdict on the same pair can change from one run to the next. Claude 5 models also think by
default, which can use up the small output limit, and a pair whose answer cannot be read stays
undecided. A graphrt-router you run yourself from before 31 December 2026 passes the temperature on,
and the command then stops with an error. The judge's `same` makes the pair equivalent (the node then says `(judged)`), anything else makes it
different. The token in `$GRAPHRT_ROUTER_TOKEN` has to be able to spend credit (an API key of the wallet that pays).

A judge is a model reading another model's text, so a judged switch is weaker than a locally checked
one. Applying it as routing is in the router's docs: the advice carries a `jev.hint_bias` patch that
leans Jev's weights for the task hint toward the cheaper tier, and Jev still decides.

## Applying a switch to the workflow file

`--apply` (with `--yes`) writes each `switch` of the advice into the workflow file once the test
is done: the node's `model` names the cheaper model, reached through the provider the test used.

```text
applied: node extract now uses openai/gpt-4o-mini in support.yaml
```

Only those words of the file change: comments, quotes, the order and the other nodes stay as they
were. Each change is checked by reading the file again: the workflow must be the one before with
only that node's model changed. When that cannot be shown (the model is a variable, or written in
a way the check cannot tell apart from other text) nothing is written and the error says what to
set by hand. A switch is a statement about the recorded run, so commit or copy the file first and
try the changed workflow on more than one recording.

## In Graphrt Desktop

The desktop app has the same tools for a recorded run: **Estimate the cost**, **See which cheaper
models to try** and **Try them on this run**. From Desktop 0.4.14 they send less than the commands
above:

- **Estimate the cost** sends, per model call of the newest recorded run, only the model name, its
  output limit and its token counts. A call without token counts is sent as text of the same length
  made of the letter x. Without a recorded run it sends, per step that calls a model, the model, how
  long the instructions are, the most the model may write and how often it may be called.
  Instructions, answers, inputs, files, tool results and step names are not sent.
- **See which cheaper models to try** sends the same names and sizes, with the most the test may
  cost and how many models to try.
- **Try them on this run** asks first, every time, and nothing runs or is sent until you agree. The
  question says what is sent and to whom. The recorded run is then played again on each model,
  through the AI provider of the first model call of the recording. From Desktop 0.4.15 only the AI
  model that is tried is really called. Every other step uses what the recorded run got, or does not
  run: plugin steps, web requests, code, documents, Knowledge search, tools and MCP tools, other
  agents used as tools, helper agents, chat and notification output and files in the agent's folder.
  No step sends, saves or changes anything. Notes in the agent's memory are read as they are now and
  go to that AI provider with the instructions, and no note is saved.
- When a step needs something the recording does not have, for example because the cheaper model
  wrote something else, the test of that model stops at that step. It is not tried again and no
  error path of the agent runs. A step that waits for your approval and a helper agent stop it the
  same way. The result says for each model how far it came. A model whose test had a step fail that
  did not fail in the recorded run, or that a limit stopped before its end, is not compared and never
  advised.
- After the test the router gets only what the comparison reads: the AI answers up to where the test
  stopped, the tools the AI asked for with what it filled in, the step names, the model names, and
  the token counts or the size of the call when there are none.

Older versions did more: 0.4.6 to 0.4.13 sent the whole recording of the run with each of these,
and up to 0.4.14 the test could run a step that sends or saves for real. Hosted Graphrt Studio has these changes since 1 January 2027. A Studio on your own servers, up to self host release 0.1.1, runs the code of Desktop 0.4.8, so it still sends the whole recording and its test can still run a step that sends or saves for real. The
full list of what the app sends is in
[privacy.md of Graphrt Desktop](https://github.com/Graphrt/graphrt-builder-desktop/blob/v0.4.16/docs/privacy.md#what-a-run-costs-and-cheaper-models).

## Not covered yet

A price source other than a router (the `prices` of a providers file). `graphrt heal
--max-cost-idr` uses the same router prices ([self-healing.md](self-healing.md)).
