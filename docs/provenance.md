# Provenance of figures

A business report is trusted when each figure in it can be traced to where it came from.
Graphrt keeps that trace in three parts, none of which a workflow pays for unless it uses them:

1. **`fact-set`** collects the figures of the data nodes as facts: an id, the value, and the
   source (node, query, file, row, column, time).
2. **`grounding.cite`** of the `llm` node makes the narrative cite the facts by id, and checks
   locally (no model call) that each figure matches a fact its sentence cites.
3. **`graphrt run --provenance-out`** and **`graphrt trace`** write the trace as JSON next to the
   result and read it back for a person.

The whole flow is the example `examples/provenance/crm-report.yaml`, which runs offline with the
recorded model of `examples/provenance/providers.replay.yaml`:

```
graphrt run examples/provenance/crm-report.yaml \
  --providers examples/provenance/providers.replay.yaml \
  --inputs-json examples/provenance/deals.json \
  --provenance-out report.provenance.json
```

## The model of a fact

```json
{ "id": "won_value", "label": "Value of the deals won", "value": 245500000, "unit": "IDR",
  "source": { "node": "totals", "kind": "code", "query": "sum(value) where stage = won",
              "file": "deals.json", "column": "value", "at": "2026-12-08T05:53:34Z" },
  "node_id": "facts", "cited_by": ["write"] }
```

`node` is the node the value was read from, `kind` its node kind (filled in the trace file),
`at` when the `fact-set` node collected it. `query`, `file`, `row` and `column` are what the
workflow author says the value is. For the SQL plugins it knows, Graphrt records the query by
itself (see [The query of a SQL node](#the-query-of-a-sql-node)). For any other node the workflow
gives it (`query: "{{#node.query#}}"` reads it from the node that ran it).

## A table as facts

`fact-set` makes one fact per cell of a table (`tables`): the id is `<id>.<key>.<column>`, the source has
the `row` and `column`, and the number of facts is limited (`max`, default 200) so a large result cannot
flood a prompt. `examples/provenance/store-report.yaml` runs it offline with a structured answer.

## The query of a SQL node

A fact read from a SQL node (`postgres.query`, `mysql.query`, `sqlite.query`, ...) records the
statement, its parameters and the connection of that node as its source, with no `source.query` to
write. Credentials of a URL and secret parameters never reach the trace. `capture_sql: false` turns it
off. Other nodes (a plugin Graphrt does not know as SQL) keep `source.query: "{{#node.query#}}"`.

## The narrative

The prompt lists the facts (`{{#facts.listing#}}`) and asks for `[[id]]` after each figure. With

```yaml
grounding:
  check: numbers
  cite: { facts: [facts, facts], allow: ["2026"] }
  on_fail: output        # keep the text and flag, or `error` to stop the run
```

each sentence is compared with the facts it cites, with the rounding rules of
[`check: numbers`](workflow-format.md#grounded-figures-check-numbers) (`245.5 million` is
`245500000`, `42.9%` is `0.4286` with `ratios_as_percent`). A figure with no citation is
`unsourced`, a figure no cited fact holds is a `mismatch` (an invented number), a marker that
names no fact is `unknown_fact`. See [`cite`](workflow-format.md#cited-figures-cite).

## The human readable view

- The `sources` output of the `llm` node is one line per cited fact. Put it under the report
  (the example's `report` node does) and the document carries its own source notes.
- `graphrt trace report.provenance.json` lists the facts and the figures nobody could source,
  `graphrt trace FILE won_value` follows one fact, `graphrt trace FILE --number "245.5 million"`
  finds the fact behind a figure of the report. `--json` prints the file.

## What it does not do

- The trace says which fact a sentence cites, not that the model used the fact for the right
  *meaning*: a revenue figure cited as the margin matches the value only if the numbers are the
  same. Pair `cite` with `attribution` for entity names.
- Figures inside tables a model does not write (a template fills them from a fact) need no
  check, they are the fact.
- A report that cites a fact for each figure in a structured (JSON) answer has its markers removed from
  every text field, like a text answer. The answer as the model wrote it stays in `draft`, and the
  trace keeps what was cited (`cited`, `sources`).

## Proposal for Desktop (not built)

No new menu. The run result view gets one more affordance: a figure in the output is underlined
when it comes from a cited fact, and a click opens a side card with the fact (value, node,
query, file, row, column, time) and a link to the node on the canvas. Unsourced figures get a
warning mark and the `message` of the finding. The data is the provenance file of the run, so it
needs no new runtime API, only `--provenance-out` (or the same recorder) in the run it starts.
