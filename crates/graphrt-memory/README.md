# graphrt-memory

> **Internal.** This crate is published because `graphrt-cli` depends on
> it. Its API may change in any release: depend on it only with an exact
> version (`=x.y.z`). The stable Rust surface is `graphrt-core`,
> `graphrt-llm`, `graphrt-plugin-sdk` and `graphrt-bundle`, see
> [docs/stability.md](https://github.com/Graphrt/graphrt/blob/main/docs/stability.md).

Long term memory for Graphrt agents: notes per tenant, agent and user, a write gate against secrets and planted text, keyword and optional semantic recall, files only.

Part of [Graphrt](https://github.com/Graphrt/graphrt) — **run your agent everywhere**: one small runtime for
agentic AI workflows on servers, containers, the edge and phones.

```toml
[dependencies]
graphrt-memory = "0.6"
```

- Documentation: <https://docs.rs/graphrt-memory>
- Guide: [Memory](https://github.com/Graphrt/graphrt/blob/main/docs/memory.md)
- Design: [Memory design](https://github.com/Graphrt/graphrt/blob/main/docs/memory-design.md)
- Project README: <https://github.com/Graphrt/graphrt#readme>

Licensed under the Apache License, Version 2.0.
