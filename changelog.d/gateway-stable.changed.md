- Stability: the gateway (client API, `gateway.yaml`, `graphrt deploy --target`,
  the `/internal/v1` protocol) and its local, Kubernetes, Cloud Run, ECS
  Fargate, Lambda and Fly providers are listed as stable for 1.0, after runs on
  real accounts with 50 or more samples, drain with an active run, retirement,
  long streams and platform timeouts. Azure Container Apps, active/passive HA
  and direct deploys stay preview. `docs/stability.md` says what is covered.
