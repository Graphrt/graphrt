# WebAssembly plugins

One `.wasm` file runs on every OS and CPU graphrt runs on, sandboxed: no
native code, no file system, no network unless the manifest grants
`permissions.network` (then only through graphrt's egress policy), and a CPU
budget (fuel) per call. Use it for pure logic that must run everywhere,
phones included.

## Rust guest

The guest SDK is `graphrt-wasm-guest` in `sdk/wasm/rust` of the Graphrt
repository. It is not on crates.io, so depend on it by git:

<!-- check: skip a Cargo.toml for wasm32, not built by the skill check -->
```toml
[package]
name = "upper"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
graphrt-wasm-guest = { git = "https://github.com/Graphrt/graphrt", tag = "v0.11.0" }

[profile.release]
opt-level = "z"
lto = true
panic = "abort"
strip = true
```

<!-- check: skip built for wasm32 by sdk/wasm/examples/text-tools in the Graphrt repository -->
```rust
use graphrt_wasm_guest::{export_plugin, json, Manifest, NodeSpec, Output, Plugin, PluginError, Request};

struct Upper;

impl Plugin for Upper {
    fn manifest() -> Manifest {
        Manifest::new("upper", "0.1.0").node(NodeSpec::new("upper", "Uppercase").output("text", "string"))
    }

    fn run(req: Request) -> Result<Output, PluginError> {
        let text = req
            .config_str("text")
            .ok_or_else(|| PluginError::invalid_input("`text` is required"))?;
        Ok(Output::new().with("text", json!(text.to_uppercase())))
    }
}

export_plugin!(Upper);
```

<!-- check: skip needs the wasm32 target and a Rust project -->
```sh
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown
# target/wasm32-unknown-unknown/release/upper.wasm
```

The complete example with a streaming and a branching node is
`sdk/wasm/examples/text-tools`. Tools: `Manifest::tool(name, description,
parameters)`, implement `Plugin::call_tool`, export with
`export_plugin!(MyPlugin, tools)`. Outbound HTTP:
`graphrt_wasm_guest::http(&HttpRequest { .. })`.

## Shipping the module

Two ways:

- Drop the bare `.wasm` into a plugin folder. The module describes its own
  nodes (a kind without a `.` is allowed only this way, or with
  `allow_unprefixed_kinds`).
- A folder with a manifest, for versions, checksums and permissions:

<!-- check: skip names a module this check does not build -->
```json
{
  "name": "upper",
  "version": "0.1.0",
  "runtime": "wasm",
  "module": "upper.wasm",
  "checksums": { "upper.wasm": "<sha256 of the file>" }
}
```

The repository's example module loads like any plugin:

<!-- check: skip reads plugins/examples of a Graphrt checkout -->
```sh
graphrt nodes --plugins plugins/examples --kind slugify
graphrt run plugins/examples/demo.yaml --plugins plugins/examples --input review="I love it"
```

Limits per call (defaults): 1,000,000,000 fuel, 64 MiB memory, 8 MiB request
and response, 16 HTTP requests. Node timeouts do not stop a running guest:
fuel is the CPU bound.
