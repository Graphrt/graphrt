- `graphrt estimate WORKFLOW` (and `graphrt run --estimate`) shows what a run is
  expected to cost, in rupiah and dollars with a range, before it runs: from the
  tokens of a recording (`--recording FILE`, or `--replay FILE` with
  `run --estimate`) or from the workflow's model nodes. `graphrt savings
  WORKFLOW --recording FILE` finds the model nodes a cheaper model can serve as
  well: it shows the candidates and what the test costs, and with `--yes` replays
  the recording on them (tools and data come from the recording, only the model
  calls are made), compares the answers and says which nodes to move and what
  that saves, with the routing rule to apply. Answers the local check cannot decide
  can be settled by a cheap judge model (`--judge`), with its cost shown first and capped. Prices and the comparison come
  from a graphrt-router (`--router-url`, `$GRAPHRT_ROUTER_URL`,
  `$GRAPHRT_ROUTER_TOKEN`). Behind the `cost` feature, which the slim builds
  leave out ([docs/cost.md](docs/cost.md)).
