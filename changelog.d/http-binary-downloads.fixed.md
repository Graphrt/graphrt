- `http-request`: a binary response is no longer refused past 1 MiB
  (`response_too_large ... inline file limit`). Its size is limited by
  `max_response_bytes` (at most the host's limit, 10 MiB by default), like
  text. Past 1 MiB, a run with `--workspace` writes the file under `outputs/`
  and passes it on by reference instead of as a `data:` URL; without a
  workspace it stays inline. A workspace that refuses the file fails the node
  with `file_store`.
