- `graphrt plugin run <plugin> <operation>` runs one operation of a plugin from
  the command line and prints its outputs as JSON on stdout, for tests and CI
  (`--input key=value`, `--inputs-json`, `--timeout-ms`). It runs as a one node
  workflow on the engine and plugin host of `graphrt run`, so permissions, trust
  and limits are unchanged. Exit codes: 0 succeeded, 1 failed, 2 unknown plugin or
  operation or bad inputs, 3 paused, 4 aborted. Behind the `plugin-run` feature,
  which the slim builds leave out.
