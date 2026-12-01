- `revise` of the `llm` node: while the answer has issues (numbers a
  `check: numbers` grounding does not find, a structured output that is not JSON
  of the schema, the `checks` of the `text-check` rules), the model is asked
  again in the same conversation with the issues listed, up to `max_rounds`
  times. `message` (a text or a prompt file) says what comes before the issues.
  Outputs `revisions` and `issues` (what the last answer still has), and `usage`
  counts every call. Cargo feature `revise` of `graphrt-llm`, in the default CLI.
