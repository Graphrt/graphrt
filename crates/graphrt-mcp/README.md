# graphrt-mcp

> **Internal.** This crate is published because `graphrt-cli` depends on
> it. Its API may change in any release: depend on it only with an exact
> version (`=x.y.z`). The stable Rust surface is `graphrt-core`,
> `graphrt-llm`, `graphrt-plugin-sdk` and `graphrt-bundle`, see
> [docs/stability.md](https://github.com/Graphrt/graphrt/blob/main/docs/stability.md).

Model Context Protocol (MCP) tool provider for Graphrt: exposes MCP server tools to tool and agent nodes.

Part of [Graphrt](https://github.com/Graphrt/graphrt) — **run your agent everywhere**: one small runtime for
agentic AI workflows on servers, containers, the edge and phones.

```toml
[dependencies]
graphrt-mcp = "0.6"
```

- Documentation: <https://docs.rs/graphrt-mcp>
- Guide: [Workflow format (tool and agent nodes)](https://github.com/Graphrt/graphrt/blob/main/docs/workflow-format.md)
- Project README: <https://github.com/Graphrt/graphrt#readme>

Licensed under the Apache License, Version 2.0.
