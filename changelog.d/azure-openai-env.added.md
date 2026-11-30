- Azure OpenAI from the environment: `AZURE_OPENAI_ENDPOINT` and
  `AZURE_OPENAI_API_KEY` register the `azure-openai` provider on the
  resource's v1 API (`<endpoint>/openai/v1`, the key in the `api-key`
  header, `max_completion_tokens`), so one provider serves every deployment
  by name and a deploy only needs two `--secret`s. Optional
  `AZURE_OPENAI_API_VERSION` adds `api-version` (only for preview features).
  `OpenAiConfig::azure` builds the same client in code, and
  `graphrt deploy capabilities` lists the providers a deployed server reads
  from its environment (`model_providers`).
