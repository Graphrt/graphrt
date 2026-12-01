- `llm` node: the `model` and `provider` metadata of its `node_succeeded`
  event name the fallback model that answered after a failover
  (`model.fallbacks`), not the model the node was set to. The cost was
  already charged at the answering model's price.
