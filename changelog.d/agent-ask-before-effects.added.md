- `agent`: `ask_before_effects: [write]` makes a tool whose manifest declares `effects: write` (it changes a
  record, a file or a setting) wait for a person, like a `send` or `pay` tool does; `auto_approve` still lets
  a named one run. Without the field nothing changes.
