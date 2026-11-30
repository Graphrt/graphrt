- Project config `graphrt.yaml`: the flags a project passes to every run
  (`plugins`, `default_plugins`, `trust_plugins`, `env_file`, `providers`,
  `mcp`, `knowledge`, `workflows`, `model` and the `run` budgets
  `timeout_ms`, `max_steps`, `max_tokens_per_run`, `max_cost_per_run`),
  read by `graphrt run`, `validate` and `inspect` from the workflow's folder
  or a folder above it, else from the current directory or above. Relative
  paths are read against the file's folder, a flag wins over the file, the
  file over the environment. `--config FILE` names one, `--no-config` reads
  none, and `graphrt inspect` shows which one was read. Cargo feature
  `project` (default, not in the slim builds).
- `sys.workflow_dir` (the absolute folder of the workflow file) and
  `sys.run_dir` (where `graphrt run` was started) in every `graphrt run`, and
  `workflow_dir` / `run_dir` in the plugin protocol's `node.run` params, so a
  workflow or a plugin reads paths relative to the project wherever it runs.
  The Rust, Python and TypeScript plugin SDKs expose them on `RunRequest`.
