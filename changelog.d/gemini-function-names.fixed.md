- Gemini no longer refuses an agent whose tool names it does not accept
  (a helper workflow named by an id that starts with a digit, for example):
  such tools are declared with a `_` in front and `_` for other characters,
  and Gemini's calls are mapped back to the tool's own name. Before, the call
  failed with "Invalid function name".
