- `image/generate` refused by the run's cost budget no longer fails with
  `tool_error`. An image the run cannot afford stops the run with
  `limit_exceeded` (also with `ignore_tool_errors`, and in an `agent` node,
  which no longer asks the model again), and an image without a price fails
  with `price_missing`, the error types of a model call. An app can tell "not
  enough credit" from a failed generation by the run's `error_type`.
- Under a cost budget, a paid embedder (`openai`, `openai-compatible`,
  `ollama`) without a price in the providers file now fails a knowledge node
  with `price_missing`. Add its `input_per_million` (`0` for a free local
  server) or run without a cost budget.
- Rust API: `ToolOutput` gained `error_type` (feature `tool-error-types` of
  `graphrt-core`, on with `graphrt-image` and `graphrt-llm/image-prices`) and
  `ToolOutput::typed_error`. `RagError` gained `LimitExceeded` and
  `PriceMissing`, and `Embedder` gained `is_paid`, `embed_documents_counted`
  and `embed_query_counted` (with defaults). `ToolOutput` literals already
  need `..Default::default()` since `cost_micros`.
