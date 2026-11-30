- `llm` node: `grounding.attribution` checks that every figure of a report
  stands next to the entity whose facts hold it (`check: numbers`, text or
  structured output). Entities come from run values (records with `entity`,
  `aliases` and `group`, or facts per label), with group words, a scope per
  field and small counts skipped. A misattributed figure is reported in
  `unsupported` with `reason: attribution`, `named` and `owners`. It is in the
  default CLI (feature `grounding-attribution`), not in the small agent builds.
- `grounding.on_fail: error` fails the node (kind `ungrounded`) when the
  numbers check finds something, for a `retry` or an `on_error` branch.
