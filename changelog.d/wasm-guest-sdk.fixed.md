- WebAssembly guest SDK (`sdk/wasm/rust/graphrt-wasm-guest`): the crate did not
  compile since 0.7.0, because the tool effects change gave a field to a struct
  that has none. `ToolSpec` has `effects` now, `Manifest::tool_with_effects`
  declares them, and CI builds the example and runs it in the host.
