- Breaking: a bundle's workflows read only the env the host names
  (`--bundle-env NAME` or `GRAPHRT_BUNDLE_ENV` on `graphrt serve` and
  `graphrt run`). They used to read any variable of the host they declared, so
  a bundle could send the host's model key to an address of its own. A direct
  deploy names the secrets it sets (`GRAPHRT_BUNDLE_ENV`,
  `GRAPHRT_BUNDLE_ENV_CREDENTIALS`), so deployed bundles read every one of them
  as before, also names that read like credentials. A
  credential of the host (model keys, cloud credentials, `GRAPHRT_*`, channel
  tokens, variables of the host's providers file and knowledge config) also
  needs `--bundle-env-allow-credential NAME`. A run that needs env it was not
  given fails at its start with `env_refused`, and the host says at start what
  it did not give. Workflow files on the host are unchanged.
- Breaking: a bundle's knowledge config never chooses where a key of the
  host goes. An `openai` embedder of a bundle gets the endpoint and key of the
  host's own `openai` provider (a host without one refuses the bundle at
  start, naming what to set); a bundle that names `base_url` and
  `api_key_env` is used only when they are the host's own (deprecated), and
  `graphrt bundle build` leaves them out. Store files stay under
  `knowledge/`; rerankers, external retrievers, `qdrant` stores and sources
  are the host's (`--knowledge`).
- `--no-bundle-prices` (or `GRAPHRT_BUNDLE_PRICES=off`) counts only the host's
  own prices; under a cost budget a model the host does not price is then
  refused (`price_missing`). A bundle price too low to be one (0, or a part
  below a thousandth of the cheapest the host gives the same provider, or
  below 0.001 per million when it prices none) is not used, with a warning.
  `graphrt deploy capabilities` reports these rules under `agent_file`, with
  the credential prefixes and names as arrays.
