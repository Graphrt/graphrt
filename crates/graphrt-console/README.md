# graphrt-console

> **Internal.** This crate is published because `graphrt-cli` depends on
> it. Its API may change in any release: depend on it only with an exact
> version (`=x.y.z`). The stable Rust surface is `graphrt-core`,
> `graphrt-llm`, `graphrt-plugin-sdk` and `graphrt-bundle`, see
> [docs/stability.md](https://github.com/Graphrt/graphrt/blob/main/docs/stability.md).

Admin console for self hosted graphrt servers: OIDC sign in, roles, an audit log, encrypted secrets and an agent registry with environments.

Part of [Graphrt](https://github.com/Graphrt/graphrt): **run your agent everywhere**. One small runtime for
agentic AI workflows on servers, containers, the edge and phones.

`graphrt serve --console console.yaml` uses it when `graphrt-cli` is built with the `console` feature.

```toml
[dependencies]
graphrt-console = "0.6"
```

- Documentation: <https://docs.rs/graphrt-console>
- Guide: [Admin console](https://github.com/Graphrt/graphrt/blob/main/docs/console.md)
- Project README: <https://github.com/Graphrt/graphrt#readme>

Licensed under the Apache License, Version 2.0.
