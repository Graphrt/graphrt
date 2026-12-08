# graphrt-heal

> **Internal.** This crate is published because `graphrt-cli` depends on
> it. Its API may change in any release: depend on it only with an exact
> version (`=x.y.z`). The stable contract is the `graphrt heal` command, see
> [docs/self-healing.md](https://github.com/Graphrt/graphrt/blob/main/docs/self-healing.md).

Workflows that mend themselves. When a node fails because something outside the workflow changed
(a renamed column, a new date format, a moved endpoint), this crate

1. classifies the failure and refuses the ones a YAML edit cannot fix (wrong credentials, quota,
   network, a logic bug),
2. asks a model for the smallest edit of the workflow,
3. checks the edit against a guard (never secrets, permissions, plugins or hosts),
4. proves it by running the edited workflow against the recordings of the failed run and of
   earlier good runs, and
5. only then hands back a diff for a person to approve.

Part of [Graphrt](https://github.com/Graphrt/graphrt), **run your agent everywhere**: one small runtime for
agentic AI workflows on servers, containers, the edge and phones.

Licensed under Apache-2.0.
