# Knowledge from PDFs and documents

A knowledge base is a YAML config with embedders, stores and datasets.
`graphrt kb ingest` reads files (PDF, DOCX, XLSX, PPTX, HTML, Markdown, EPUB,
CSV, email), cuts them into chunks, embeds and stores them. A workflow
searches it with a `knowledge-retrieval` node and hands the chunks to a model.

## Config

<!-- check: file knowledge.yaml -->
```yaml
embedders:
  offline: { type: hash, dimensions: 256 }
stores:
  local: { type: sqlite, path: kb.db }
datasets:
  - id: handbook
    name: Company handbook
    store: local
    embedder: offline
    chunking: { max_chars: 800, overlap: 100 }
```

`hash` needs no model and is good for tests only. To test an agent end to end
without an embedding key, use `hash` with one small document. It only matches
shared words, so what it retrieves says nothing about real retrieval quality.
For real answers pick one:

<!-- check: skip alternatives for the embedders map -->
```yaml
embedders:
  openai: { type: openai, model: text-embedding-3-small, api_key_env: OPENAI_API_KEY }
  ollama: { type: ollama, model: nomic-embed-text }
  local: { type: local, model: sentence-transformers/all-MiniLM-L6-v2 }
```

- Store paths (`kb.db`) are relative to the directory the command runs in,
  not to the config file.
- Changing the embedder changes the vectors: ingest the dataset again.
- `chunking.split_pages: true` keeps a chunk inside one PDF page, and chunks
  record `page` metadata.
- `scope: user` on a dataset keeps every user's documents apart (needs
  `sys.user_id` in every run).

## Ingest and query

<!-- check: file docs/leave.md -->
```markdown
# Leave

Every employee gets 25 days of paid leave a year. Unused days move to the
next year, at most 5 of them.
```

<!-- check: sh -->
```sh
graphrt kb --knowledge knowledge.yaml ingest --dataset handbook docs/leave.md
graphrt kb --knowledge knowledge.yaml query --dataset handbook "paid leave days"
# => 25 days of paid leave
```

A PDF goes in the same way: `graphrt kb --knowledge knowledge.yaml ingest
--dataset handbook handbook.pdf`. `--replace` replaces documents ingested
before.

## Answer from the knowledge base

<!-- check: workflow handbook-qa.yaml -->
```yaml
version: "1"
name: handbook-qa
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: question, type: paragraph, required: true }
    - id: retrieve
      type: knowledge-retrieval
      query_variable_selector: [start, question]
      dataset_ids: [handbook]
      retrieval_mode: multiple
      multiple_retrieval_config: { top_k: 3, score_threshold: 0.1 }
    - id: answer_llm
      type: llm
      model: { provider: openai, name: gpt-5.4-mini }
      context: { enabled: true, variable_selector: [retrieve, result] }
      prompt_template:
        - role: system
          text: |
            Answer using only the context below. If the answer is not in it, say you do not know.
            Context:
            {{#context#}}
        - { role: user, text: "{{#start.question#}}" }
    - id: answer
      type: answer
      answer: "{{#answer_llm.text#}}"
  edges:
    - { source: start, target: retrieve }
    - { source: retrieve, target: answer_llm }
    - { source: answer_llm, target: answer }
```

<!-- check: skip calls a model -->
```sh
graphrt run handbook-qa.yaml --knowledge knowledge.yaml --input question="How many leave days do I get?"
```

The same `knowledge-retrieval` node can feed an `agent` instead of an `llm`:
put `{{#retrieve.result#}}` in its `query` or `instruction`. To check
retrieval without a model, end the workflow at the retrieval node:

<!-- check: workflow retrieve-only.yaml -->
```yaml
version: "1"
name: retrieve-only
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: question, type: paragraph, required: true }
    - id: retrieve
      type: knowledge-retrieval
      query_variable_selector: [start, question]
      dataset_ids: [handbook]
    - id: end
      type: end
      outputs:
        - { variable: chunks, value_selector: [retrieve, result] }
  edges:
    - { source: start, target: retrieve }
    - { source: retrieve, target: end }
```

<!-- check: sh -->
```sh
graphrt run retrieve-only.yaml --knowledge knowledge.yaml --input question="leave days" -o json
# => 25 days
```

## Writing from workflows

`knowledge-index` adds or replaces documents from a run, and
`knowledge-list` lists them without a query. `graphrt serve --knowledge`
also serves `/v1/knowledge` for uploads (PDFs included) from an app. Keep a
knowledge base in sync with web sites, Google Drive, Notion or SharePoint
with `sources:` in the config and `graphrt kb sync` (see
`docs/knowledge-connectors.md` in the Graphrt repository).
