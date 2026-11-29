- Breaking: a bundle's workflows read only the env the host names
  (`--bundle-env NAME` or `GRAPHRT_BUNDLE_ENV` on `graphrt serve` and
  `graphrt run`). They used to read any variable of the host they declared, so
  a bundle could send the host's model key to an address of its own. A direct
  deploy names the secrets it sets, so deployed bundles read them as before. A
  credential of the host (model keys, cloud credentials, `GRAPHRT_*`, channel
  tokens, variables of the host's providers file and knowledge config) also
  needs `--bundle-env-allow-credential NAME`. A run that needs env it was not
  given fails at its start with `env_refused`, and the host says at start what
  it did not give. Workflow files on the host are unchanged.
- Breaking: a bundle's knowledge config names no endpoint (`base_url`, `url`)
  and no credential (`api_key_env`, `*_env`, `headers`, `${VAR}`): refused at
  `graphrt bundle build` and when a bundle opens. Knowledge that reaches a
  service is configured by the host (`--knowledge`).
- `--no-bundle-prices` (or `GRAPHRT_BUNDLE_PRICES=off`) counts only the host's
  own prices; under a cost budget a model the host does not price is then
  refused (`price_missing`). A bundle price too low to be one (0, below a
  hundredth of the cheapest the host gives the same provider, or below 0.001
  per million when it prices none) is not used, with a warning.
  `graphrt deploy capabilities` reports these rules under `agent_file`.
