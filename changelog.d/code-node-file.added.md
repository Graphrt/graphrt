- `code` node: `code: {file: ../merge.js}` reads the source from a file
  relative to the workflow, like `prompt_template[].file`. It is read when the
  workflow is loaded, so `graphrt validate` reports a missing or empty file,
  the fingerprint of a paused run covers the source and `graphrt bundle build`
  carries it.
