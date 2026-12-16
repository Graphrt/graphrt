- `graphrt serve`: every error answer (400 and above) is JSON with one envelope,
  `{"error", "type", "status"}`, also the ones that were plain text or empty: a body
  that is not JSON (`400`), a missing JSON content type (`415`), a field of the wrong
  type (`422`), an unknown path (`404`), a wrong method (`405`) and a body over the
  limit (`413`). `error` is unchanged and `type` and `status` are added, so clients
  that read the status code or `error` keep working. `/healthz` and `/readyz` keep
  their plain words. The cargo feature `json-errors` (default builds, not the slim ones) turns it on. See [serving.md](docs/serving.md#errors).
