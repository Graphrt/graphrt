- The size budget of `agent-slim-gateway` on aarch64 Linux is +81 KiB over
  `agent-slim` (was +77): the gateway agent applies the token and cost budget
  of a run request since 0.6.4 (`bench/budgets.toml` says what grew).
