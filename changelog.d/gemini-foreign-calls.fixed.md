- Gemini 3 no longer refuses an agent turn after a failover from another
  provider: tool calls that Gemini did not make (another model's, or a
  history the host wrote) are sent with Google's documented placeholder
  thought signature on each step's first call. Before, the turn failed with
  "Function call is missing a thought_signature".
