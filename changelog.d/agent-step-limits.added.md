- `agent`: `max_tool_calls` limits the tool calls of one run of the step over all its turns, and
  `budget: { max_total_tokens, max_cost_micros }` is the step's own token and cost limit next to the
  run's. When either is reached the step answers once more without tools and ends with
  `stopped_reason: max_tool_calls` or `budget`; it never fails for its own limits. Both are optional,
  so existing workflows run as before.
