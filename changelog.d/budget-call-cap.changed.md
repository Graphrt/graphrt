- A run's token and cost budget is checked before every model call, not only
  after it: the call's input is estimated, its output (`max_tokens`) is
  capped to what the budget leaves (tokens left, and the cost left at the
  model's output price), and a call whose input alone does not fit is not
  made (`limit_exceeded`). A run passes its budget by at most the error of
  the last call's input estimate, or by one answer's excess when more than
  4 096 output tokens are left. See `docs/workflow-format.md`.
