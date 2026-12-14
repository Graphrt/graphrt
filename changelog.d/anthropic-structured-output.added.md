- Anthropic: an `llm` node's structured output schema is sent as native
  structured output (`output_config.format`) to the Claude models that take it
  (Fable, Mythos, Opus 4.5+, Sonnet 4.6+, Haiku 4.5+, generation 5), adapted to
  the API's schema rules; older models and schemas the API refuses get the
  schema in the system prompt as before, with a warning saying why.
- `completion_params.effort` (`ChatRequest::effort`) is a first-class
  parameter: Anthropic sends it as `output_config.effort` (`low` to `max`,
  checked before the call), OpenAI as `reasoning_effort`; Gemini and Bedrock
  refuse it, and their fallbacks get the request without it.
