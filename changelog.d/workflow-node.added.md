- `workflow` node: runs another workflow as one step, with no model in the
  loop: `workflow: <name>` and `inputs` (values or templates, a lone
  placeholder keeps its type). The child is a child run of the same run, as
  `subagents` are (the parent's `sys`, its own `env`, shared step and token
  budgets, deadline and depth limit, so a workflow that runs itself stops at
  `max_depth`), works inside `iteration`, and a child that pauses pauses the
  run and resumes where it stopped. Its outputs are the child's run outputs.
  `graphrt run` reads the child from the workflow's folder (or
  `--workflows DIR`), `graphrt serve` links the workflow it serves under that
  name, `graphrt bundle build` carries it, and `graphrt validate` and `run`
  check `inputs` against the child's start variables. Cargo feature
  `subagents`.
- Prompt text from a file: a `prompt_template` message may name a `file`
  (relative to the workflow file, `required` and `strip_comments` default to
  true) instead of `text`. It is read when the workflow is loaded, a missing
  or empty file is a located validation error, the fingerprint of a paused
  run covers the text, and a bundle stores it. Library:
  `graphrt_core::prompt_files`, `validate::validate_text_with`.
