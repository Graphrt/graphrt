# graphrt-wasm-guest

Guest SDK for writing [graphrt](https://github.com/Graphrt/graphrt) WebAssembly plugins in Rust: implement
`Plugin`, call `export_plugin!`, build for `wasm32-unknown-unknown`, and any graphrt host loads the module
with fuel and memory limits.

```rust
use graphrt_wasm_guest::{export_plugin, json, Manifest, NodeSpec, Output, Plugin, PluginError, Request};

struct Upper;

impl Plugin for Upper {
    fn manifest() -> Manifest {
        Manifest::new("upper", "0.1.0").node(NodeSpec::new("upper", "Uppercase").output("text", "string"))
    }
    fn run(req: Request) -> Result<Output, PluginError> {
        let text = req.config_str("text").unwrap_or_default();
        Ok(Output::new().with("text", json!(text.to_uppercase())))
    }
}

export_plugin!(Upper);
```

Build with `cargo build --release --target wasm32-unknown-unknown` and `[lib] crate-type = ["cdylib"]`.
The ABI, the security model and the limits are in
[docs/wasm-plugins.md](https://github.com/Graphrt/graphrt/blob/main/docs/wasm-plugins.md), and a complete
example is in [sdk/wasm/examples/text-tools](https://github.com/Graphrt/graphrt/tree/main/sdk/wasm/examples/text-tools).

This crate has its own version number: it changes when the SDK changes, not at every graphrt release.
The release workflow publishes a new version to crates.io when `version` in `Cargo.toml` is one that
crates.io does not have yet.
