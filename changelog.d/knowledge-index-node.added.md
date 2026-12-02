- `knowledge-index` node: workflows add, replace and delete knowledge base
  documents (`document` with templated `document_id`, `text`, `title` and
  `metadata`, or many from `documents_selector`). It reports
  `{stored, skipped, removed}` chunks, checks a whole batch before the first
  write (`max_documents`, `max_text_chars`, metadata size, reserved keys, no
  secrets or files) and never embeds unchanged text again.
- `scope: user` on a dataset of the knowledge config keeps each user's
  documents apart. `knowledge-index` writes and `knowledge-retrieval` reads
  only the partition of the run's user (`sys.user_id` with its source), with
  no metadata filter in the workflow, and a run without a user is refused.
  `POST /v1/knowledge/retrieve` takes `user` for such datasets.
  `KnowledgeBase::retrieve_as`, `upsert_document_as`, `delete_document_as`
  and `set_scope` are the library side.
