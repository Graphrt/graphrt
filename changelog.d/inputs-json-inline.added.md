- `--inputs-json` of `graphrt run` (and `graphrt plugin run`) takes the JSON
  object inline when the value starts with `{`, besides a file path or `-` for
  stdin. A file whose name starts with `{` is still read as a file, so no
  command that worked before changes.
