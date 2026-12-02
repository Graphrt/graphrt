- `knowledge-index` and `knowledge-retrieval` count what embedding costs: the
  `input_per_million` price of the embedding model in the providers file
  (under the embedder's name in the knowledge config, or its new `provider`
  key) prices the tokens the API reports, else four characters a token. The
  cost is the node's `usage.cost_micros` and part of the run's, the tokens
  its `embedding_tokens` metadata. Under a cost budget each call is checked
  before it is made (`limit_exceeded`), and a paid embedder without a price
  fails the node with `price_missing`. The `local` and `hash` embedders need
  no price.
