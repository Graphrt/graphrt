- Stability: gateway active/passive (HA), the Prometheus metric names of the
  gateway and direct deploys to Fly, Cloud Run and Lambda (`graphrt deploy
  --direct` and its JSON Lines) are now listed as stable for 1.0, after runs
  with real failures (`kill -9`, `SIGSTOP` and `SIGTERM` of the active under
  load, no lost or repeated run) and on real accounts of all three clouds. The
  metric names, types and labels are in `docs/schemas/gateway-metrics.txt` and a
  test compares them with `/metrics`. `--schedule`, `--channel`, `--push`,
  Python plugins and large bundles of direct deploys, and the Azure Container
  Apps provider, stay preview. `docs/compatibility.md` lists the same surfaces
  as `docs/stability.md`.
