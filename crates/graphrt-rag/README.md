# graphrt-rag

> **Internal.** This crate is published because `graphrt-cli` depends on
> it. Its API may change in any release: depend on it only with an exact
> version (`=x.y.z`). The stable Rust surface is `graphrt-core`,
> `graphrt-llm`, `graphrt-plugin-sdk` and `graphrt-bundle`, see
> [docs/stability.md](https://github.com/Graphrt/graphrt/blob/main/docs/stability.md).

Retrieval building blocks for Graphrt: embedders, vector stores, hybrid search, reranking, chunking and the knowledge-retrieval node.

Part of [Graphrt](https://github.com/Graphrt/graphrt) — **run your agent everywhere**: one small runtime for
agentic AI workflows on servers, containers, the edge and phones.

```toml
[dependencies]
graphrt-rag = "0.6"
```

- Documentation: <https://docs.rs/graphrt-rag>
- Guide: [Workflow format (knowledge-retrieval node)](https://github.com/Graphrt/graphrt/blob/main/docs/workflow-format.md)
- Project README: <https://github.com/Graphrt/graphrt#readme>

Licensed under the Apache License, Version 2.0.
