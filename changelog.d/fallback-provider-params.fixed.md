- `model.fallbacks`: a fallback of another API than the primary's no longer
  gets the primary's provider-specific `completion_params`. OpenAI's
  `presence_penalty`, `frequency_penalty`, `logit_bias` and the like were sent
  to Bedrock (`additionalModelRequestFields`), Gemini or Anthropic, which
  refused them, so the failover itself failed. Such a fallback now gets only
  the parameters its API has an equivalent for (`seed` for Gemini, `top_k`
  and `thinking` between Anthropic, Gemini and Claude on Bedrock), and the
  step's `warnings` name the ones left out, without their values. The common
  parameters (`temperature`, `top_p`, `max_tokens`, `stop`) still reach every
  fallback, and the primary model and fallbacks of the same API are unchanged.
  `ChatModel::param_dialect` (default `None`) tells which API a custom model
  speaks.
