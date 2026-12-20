- **Breaking** (`graphrt-llm`): `AgentConfig` is `#[non_exhaustive]`, so code outside the crate can no
  longer build it with a struct literal. Use `AgentConfig::new(model)`, which gives what a document
  with only `model` gets, and set the public fields afterwards. Nothing in graphrt builds it with a
  literal (it is read from the document). New fields of the `agent` node, like `max_tool_calls`,
  `budget` and `ask_before_effects`, then no longer break the API.
