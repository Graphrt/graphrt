- Claude 4.1 and later (Haiku 4.5, Sonnet 4.5 and 4.6, Opus 4.1 and later)
  refuse `temperature` and `top_p` in one request. With both set, the
  `anthropic` and `bedrock` providers now send these models the temperature
  only, and the step's `warnings` name `top_p`. Before, the request failed
  with "`temperature` and `top_p` cannot both be specified for this model",
  as the primary model and as a `model.fallbacks` entry. Earlier Claude
  models and other models still get both.
