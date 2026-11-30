- `graphrt deploy --direct`: the deploy result names the image the version
  runs (`image`, on Fly.io and AWS Lambda as already on Cloud Run), and
  `deploy status` names the image of the serving version on Fly.io and Cloud
  Run. A caller (Graphrt Desktop) can tell which graphrt serves an online
  agent and when it is older than the CLI. `docs/deploy-direct.md` says how a
  deployment moves to a newer graphrt: the same agent file under a new
  `--version` label.
