- Providers file: a provider is built when a model node, a fallback or `--model`
  uses it. Before, one provider with an unset `api_key_env` (or `${VAR}`)
  stopped every run with `provider openai: environment variable OPENAI_API_KEY
  is not set`, even when no node used it. Now the file loads, and a call to a
  provider without its variable fails with the same message, naming it. A
  fallback fails only when a call fails over to it. Mistakes in the entry
  itself are still errors when the file loads.
