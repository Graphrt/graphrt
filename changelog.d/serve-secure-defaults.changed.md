- **Breaking:** `graphrt serve` without an API key refuses to start on an
  address other hosts can reach (anything but loopback, a Unix socket or a
  named pipe), where it used to print a warning. Set `GRAPHRT_API_KEY`, listen
  on `127.0.0.1`, or pass `--insecure-open` to serve the API open on purpose.
  The container image binds `0.0.0.0`, so it needs the key (or the flag) too.
- **Breaking:** a client `snapshot` in `POST /v1/runs/{id}/resume` must come
  with the `snapshot_signature` the server gave out with it (in the paused
  response and the `run_paused` event), unchanged. An unsigned or changed
  snapshot is `400`. The key is derived from the API key, so replicas sharing
  it and restarts keep accepting signatures. `--allow-unsigned-snapshots`
  restores the old behaviour. Resuming without a `snapshot` (from the stored
  one) is unchanged.
- **Breaking:** an agent behind a gateway (`--trust-gateway`) without an API
  key, on an address other hosts can reach, serves only the signed
  `/internal/v1` routes and the health checks (`403` for the rest). Its public
  `/v1` API was open to anyone who reached the port.
