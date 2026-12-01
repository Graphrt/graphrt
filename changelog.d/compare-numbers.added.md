- Templates: the `compare_numbers(reference)` filter compares the numbers of a
  text with those of a reference text, read and matched as `check: numbers`
  reads them with rounding both ways, and gives the numbers in both, only in
  the text and only in the reference with their counts, for an evaluation
  report per section (`graphrt_core::grounding::compare_numbers`, feature
  `compare-numbers`).
- Templates: the `number(decimals=0)` and `percent(decimals=2)` filters write
  numbers with thousands separators and a fixed number of decimals, for
  `rule-check` messages such as `{{ facts.share | percent }}` (feature
  `number-format`, turned on by `rule-check`).
- `graphrt eval`: the `numbers` assertion scores the share of a reference
  text's numbers the output states, passes at `threshold` (default 1) and names
  the missing and the added numbers in its reason.
