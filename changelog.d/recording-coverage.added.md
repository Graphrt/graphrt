- Recording and replaying cover the rest of a run. Embeddings (`knowledge-index`
  and long term memory), image generation, and the `knowledge-retrieval`, `code`
  and `document-extractor` nodes are recorded, and so are the WebAssembly plugin
  nodes of a `.grt` bundle. A replay needs no embedding key, no vector store and
  no image key. `graphrt serve` and `graphrt eval` take `--record`, `--replay`,
  `--record-missing`, `--redact` and `--ignore`. New `graphrt recording show FILE`
  sums up a recording node by node (models, tokens, time) and `graphrt recording
  diff A B` shows how two recordings differ, for example two models or two
  versions of a workflow. Calls now carry an optional `ms` and the format has a
  new `embedding` kind ([docs/recording.md](docs/recording.md)).
