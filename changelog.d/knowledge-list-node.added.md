- The `knowledge-list` node lists the documents of a knowledge dataset page by
  page (`limit` up to 100, `after` cursor, `next` output) with an optional
  metadata filter (`metadata_filtering_conditions`, templated values), or
  reads one document with `document_id`. Each document comes back as
  `{document_id, title, text, metadata}`, its text put back together from the
  chunks. A `scope: user` dataset lists the run's user's documents only, and a
  run without a user fails with `invalid_input`. Rust API:
  `KnowledgeBase::list_documents_as` and `KnowledgeBase::document_chunks_as`.
