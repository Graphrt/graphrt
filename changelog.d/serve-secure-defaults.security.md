- A caller holding the API key can no longer resume a run from a forged
  snapshot to skip a human approval or lower what the run spent against
  `--max-tokens-per-run` and `--max-cost-per-run`: client snapshots are signed
  by the server (HMAC-SHA256) and checked on resume.
