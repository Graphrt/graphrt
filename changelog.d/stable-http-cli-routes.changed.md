- Stable from now on, with the guarantees of [stability.md](docs/stability.md):
  the knowledge base routes (without `/v1/knowledge/sources`), `/v1/files*`,
  `/v1/conversations*`, `/v1/devices*`, `/v1/approvals*`, `GET /v1/hooks`,
  `POST /v1/hooks/{hook}`, `GET /v1/nodes`, `POST /v1/validate`, `/v1/memory/*`,
  `/v1/me/memory/*`, `/v1/skills*` and `/v1/learning/*` of `graphrt serve`, and the
  commands `eval`, `nodes`, `schema`, `inspect`, `plugin` (`list`, `install`,
  `search`, `remove`, `info`, `run`, `check`, `new`), `skill`, `learn`, `memory`
  and `kb`. `docs/schemas/serve-v1.openapi.json` lists the routes, and the tests
  `serve_openapi`, `serve_stable_routes` and `cli_docs` lock them. Channels, the
  console, the monitoring and chat pages, Web Push, knowledge sources and the
  other commands stay preview.
