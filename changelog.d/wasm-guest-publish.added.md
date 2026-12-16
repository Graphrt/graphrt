- `graphrt-wasm-guest`, the Rust guest SDK for WebAssembly plugins, is published to
  crates.io by the release workflow whenever its `version` (in
  `sdk/wasm/rust/graphrt-wasm-guest/Cargo.toml`, its own number) is not there yet. CI
  checks that the package builds as crates.io would build it.
