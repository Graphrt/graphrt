- `graphrt gateway`: `docs/schemas/gateway-metrics.txt` lists every metric of
  `/metrics` with its type and label names, and the `metrics_contract` test
  fails when a metric is removed, renamed, retyped or added without a line
  there and in `docs/gateway.md` (which now names `lost_executions_total` too).
