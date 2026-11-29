- Breaking for apps: a bundle the embedded runtime loads (`loadBundle` on
  Android and iOS) reads none of the runtime's `env` until the app names it:
  `allowEnv(names)` on the workflow handle, and `allowCredential(names)` too
  for a name that reads like a credential of the app (model keys, cloud
  credentials, `GRAPHRT_*`, the variables of the runtime's providers,
  knowledge and MCP config). A run that needs a variable it was not given
  fails with `env_refused`. Workflows of the app's own (`loadWorkflow`) are
  unchanged. See `docs/mobile.md`.
- `graphrt run app.grt --workflows DIR` is refused: a bundle runs the
  workflows it carries and never a workflow of the host by a subagent name
  (`--workflows` is for `graphrt bundle build` and for workflow files).
