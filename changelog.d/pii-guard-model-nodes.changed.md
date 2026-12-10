- `pii_guard` now also guards the `agent`, `question-classifier` and
  `parameter-extractor` nodes, and the `pii_guard` of the document is their
  default too (it reached only `llm` nodes, so those three sent personal data
  unchecked). An agent is checked before every turn, the results of its tools
  included. **Changes behavior:** a document with `pii_guard: block` at its top
  now stops such a node with `pii_detected` when its model input holds personal
  data. Set `pii_guard: off` on a node to leave it out.
