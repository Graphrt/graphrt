- Breaking: a bundle's providers file brings prices only. `graphrt run` and
  `graphrt serve` never build its entries, so a bundle no longer adds a
  provider or changes the endpoint, headers or credentials of one (it used to
  replace a host provider of the same name, such as the `openai` of
  `OPENAI_BASE_URL`, when the host gave no `--providers`). The host configures
  every provider a bundle needs. Its prices count for the host's providers, by
  name or alias, for the models the host leaves unpriced, and a price of 0 is
  not used. `graphrt bundle build` and opening a bundle refuse a providers
  file whose prices are not prices.
- A providers file takes a top level `prices`
  (`{provider: {model: {input_per_million, output_per_million}}}`), also for a
  provider of the environment, and may carry only prices (`providers: []`).
  `graphrt deploy capabilities` says so under `agent_file.prices`
  (`prices_only`).
