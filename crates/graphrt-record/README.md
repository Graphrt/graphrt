# graphrt-record

> **Internal.** This crate is published because `graphrt-cli` depends on
> it. Its API may change in any release: depend on it only with an exact
> version (`=x.y.z`). The stable contract is the recording file format, see
> [docs/recording.md](https://github.com/Graphrt/graphrt/blob/main/docs/recording.md).

Record the calls that leave a graphrt run (models, tools, plugins and HTTP requests) to one JSON Lines
file, and replay them offline with the same answers. It powers `graphrt run --record` and `--replay`.

Part of [Graphrt](https://github.com/Graphrt/graphrt), **run your agent everywhere**: one small runtime for
agentic AI workflows on servers, containers, the edge and phones.

```rust,ignore
use graphrt_record::{Mode, Recording, Rules, Session, instrument_tools};

let session = Session::open(path, Mode::Replay, Rules::new(&[], &[]), None)?;
let tools = instrument_tools(&tool_registry, &session); // put this in the run's services
let recording = Recording::load(path)?;                  // or just read the file
```

Licensed under Apache-2.0.
