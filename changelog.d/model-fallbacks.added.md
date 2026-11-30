- Model fallbacks: `model.fallbacks` of the `llm`, `agent`, classifier and
  extractor nodes lists models (provider + model or Azure deployment) tried in
  order when the provider fails with a 5xx, a network error or no response in
  30 s, or with a 429 after the node's retries. Auth and request errors never
  fail over; a stream fails over only before its first token. A per-provider
  circuit breaker skips a provider after 3 failures in a row for 30 s. The
  call is charged at the price of the model that answered, and
  `model_failover` progress tells which one and why. `graphrt deploy
  capabilities` lists `model_fallbacks: true`.
