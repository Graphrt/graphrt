- `graphrt deploy` to a remote target (Cloud Run, ECS, Lambda, Container Apps,
  Kubernetes) sets `GRAPHRT_DEPLOYMENT` and `GRAPHRT_DEPLOYMENT_VERSION` for the
  agents, as the Fly driver always did. Before, an agent started with
  `--trust-gateway` and without `--deployment` in the container command exited
  with status 2. A value given with `--env` still wins.
