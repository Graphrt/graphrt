- `graphrt kb ingest`: ingesting a file again now replaces its earlier version,
  as `POST /v1/knowledge/datasets/{dataset}/documents` does. Before, without
  `--replace` the chunks the new text no longer has stayed in the dataset and a
  search returned both the old and the new wording. `--keep-old` keeps the
  earlier chunks, `--replace` is still accepted. `graphrt kb query` with an
  unknown dataset now exits with 2, like `ingest`.
