- Telemetry collector: `GET /v1/summary` answers signed, aggregate counts (active installs,
  versions, runs per day) for the maintainer's dashboard, so it needs no Cloudflare API token. It
  exists only once the Worker has the secrets `SUMMARY_KEY` and `SUMMARY_CLIENT`; what the CLI sends
  does not change.
