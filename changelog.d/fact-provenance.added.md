- Provenance of figures: the `fact-set` node collects the figures of a report as facts with an
  id, a value and a source (node, query, file, row, column, time), `grounding.cite` of the
  `llm` node makes the narrative cite them as `[[id]]` and checks each figure against the facts
  its sentence cites (`unsourced`, `mismatch`, `unknown_fact`; `on_fail: error` stops the run),
  `graphrt run --provenance-out FILE` writes the trace as JSON and `graphrt trace` reads it back
  (one fact, or the fact behind a figure). The example `examples/provenance/crm-report.yaml`
  runs offline. Behind the `fact-set` and `provenance` features, which the slim builds leave out.
- `kind: replay` providers (recorded model responses) are now in the default CLI, so offline
  examples run with `graphrt run --providers`.
