- Model providers: `GRAPHRT_ROUTER_URL`, `GRAPHRT_ROUTER_TOKEN`, `GRAPHRT_ROUTER_TEAM` and `GRAPHRT_ROUTER_ACTOR`
  make the `graphrt` provider (Graphrt Credit through the Graphrt router): the service token is the bearer, and the
  team and the member go in `x-graphrt-team` and `x-graphrt-actor`. Without `GRAPHRT_ROUTER_TEAM` nothing changes
  (the URL and token alone stay for `graphrt estimate`). `graphrt deploy capabilities` lists it under
  `model_providers`, and a direct deploy never names the four variables for the bundle, so an agent cannot read the
  team's token.
