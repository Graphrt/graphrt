# graphrt-wasm

> **Internal.** This crate is published because `graphrt-cli` depends on
> it. Its API may change in any release: depend on it only with an exact
> version (`=x.y.z`). The stable Rust surface is `graphrt-core`,
> `graphrt-llm`, `graphrt-plugin-sdk` and `graphrt-bundle`, see
> [docs/stability.md](https://github.com/Graphrt/graphrt/blob/main/docs/stability.md).

Sandboxed WebAssembly plugins for graphrt: add node kinds from portable .wasm modules with fuel and memory limits.

Part of [graphrt](https://github.com/Graphrt/graphrt) — **run your agent everywhere**: one small runtime for
agentic AI workflows on servers, containers, the edge and phones.

```toml
[dependencies]
graphrt-wasm = "0.6"
```

- Documentation: <https://docs.rs/graphrt-wasm>
- Guide: [WebAssembly plugins](https://github.com/Graphrt/graphrt/blob/main/docs/wasm-plugins.md)
- Project README: <https://github.com/Graphrt/graphrt#readme>

Licensed under the Apache License, Version 2.0.
