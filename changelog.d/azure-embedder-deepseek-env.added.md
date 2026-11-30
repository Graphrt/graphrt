- DeepSeek from the environment: `DEEPSEEK_API_KEY` (optional
  `DEEPSEEK_BASE_URL`, default `https://api.deepseek.com/v1`) registers the
  `deepseek` provider, so a deploy with `--secret DEEPSEEK_API_KEY` runs
  DeepSeek steps. `graphrt deploy capabilities` lists it in `model_providers`.
- A bundle's knowledge may name an `azure-openai` embedder (its model is an
  embedding deployment): the host fills it from `AZURE_OPENAI_ENDPOINT` and
  `AZURE_OPENAI_API_KEY` (v1 API, `api-key` header), and
  `agent_file.knowledge.host_embedders` lists `azure-openai`.
