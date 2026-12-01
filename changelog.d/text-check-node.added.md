- `text-check` node: checks the written text of a value against rules from the
  workflow or from a value an earlier node computed. `forbid` takes phrases,
  regular expressions and the `email` and `phone` detectors (with `replace` for
  the `fixed` output), `require` the texts a field must state, `paragraphs` the
  number of paragraphs per field, and `issues` the findings of other checks such
  as the `unsupported` items of an `llm` node's `grounding`. Outputs `passed`,
  `issues`, `issues_total`, `notes` (one line per issue, for a revision prompt)
  and `fixed`. `on_fail: error` stops the run, for a guard before a payload is
  sent. Cargo feature `text-check` of `graphrt-core`, in the default CLI.
