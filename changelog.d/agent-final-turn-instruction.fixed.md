- `agent`: the forced final turn (last iteration, or a budget that affords only
  an answer) now also tells the model in a system message to answer from the
  tool results it already has. With only `tool_choice: none`, gpt-5.4 models
  often answered that they could not look anything up and ignored the results
  (gpt-5.4-nano on Azure OpenAI: 3 of 3 runs before, 0 of 6 after), and
  Bedrock cannot forbid a call at all. The tool definitions and history are
  sent as before; the message is not kept in the agent's history.
