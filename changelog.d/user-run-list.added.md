- `GET /v1/runs` accepts a verified user token (`--verify-jwt`): it lists only
  the runs started with that user's token (`workflow`, `status`, `limit` and
  `cursor` as before), each record filtered as `GET /v1/runs/{id}` filters it
  for the user. The API key and device tokens still list every run, and chat
  guests list nothing. The TypeScript client's `listRuns` works with
  `userToken`.
