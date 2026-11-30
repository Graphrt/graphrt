- `grounding.check: numbers` on the `llm` node: every number of the answer
  must be one of the facts, the words are left to the writer. Numbers match
  with rounding at the precision they are written with (`numbers.tolerance:
  rounding`, default, or `exact`), a percentage matches its ratio with
  `numbers.ratios_as_percent` (`13.19%` and `0.1319`), notations and
  multipliers are read (`1.234.567`, `13,19`, `2 jt`, `1.5 million`), and JSON
  facts are taken as numbers. It works with structured output: every string
  field is checked. `unsupported` lists `{field, number, sentence}` and
  `on_fail: output` keeps the answer as written (and streamed) instead of the
  `fallback`, so a revision step can fix only what was found. Library:
  `graphrt_core::grounding::figures`.
