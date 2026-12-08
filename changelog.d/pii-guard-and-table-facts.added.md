- `pii_guard: off|warn|block` on the `llm` node, and at the top of a document as the default of its
  `llm` nodes: what the model is sent is checked locally for email, phone, NIK, NPWP, card and bank
  account numbers, so a workflow cannot forget a guard node. `block` fails with `pii_detected` before
  the call, naming the type, count and place, never a value. Masked tokens such as `[EMAIL_1]` pass.
  Behind the `pii-guard` feature (default CLI, not the slim builds). Example `examples/pii-guard/`.
- `fact-set` `tables`: one fact per chosen cell of a query result or a file, with its row and column,
  limited by `max` (`fact_limit` rather than lost rows, or `on_over: truncate`).
- `fact-set` records the statement, parameters and connection (no credentials, secrets shown as
  `[secret]`) of a SQL node as the source of the facts read from it (`capture_sql: false` turns it off).
- The `[[id]]` markers of `grounding.cite` are removed from structured (JSON) answers like from text,
  `draft` keeps the original and the trace keeps what was cited.
