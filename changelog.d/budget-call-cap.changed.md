- A run's token and cost budget is checked before every model call, not only
  after it: the call's input is estimated and its output limited to what the
  budget leaves (tokens left, and the cost left at the model's output price),
  without ever raising the node's or the providers file's own `max_tokens`.
  A call whose input alone does not fit is not made (`limit_exceeded`), an
  agent that can afford an answer but not a tool call answers without tools
  (`stopped_reason: budget`), and an answer cut at the budget says so. A run
  passes its budget by at most the error of the last call's input estimate,
  one answer's excess when more than 4 096 output tokens are left, or what
  was left once for each further call made at the same time. See
  `docs/workflow-format.md`.
