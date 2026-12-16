- Docs: `SECURITY.md` names 1.0.x and 0.18.x as the supported lines (it still said 0.12.x), and it
  and `ROADMAP.md` list the stable and preview surfaces as `docs/stability.md` does. The WebAssembly
  guest SDK page says the crate is on crates.io (`graphrt-wasm-guest = "0.1"`).
- Release: the `cargo semver-checks` job checks 1.0.0 and its candidates as a minor release. A change
  from 0.x to 1.0.0 is a major one for the tool, which then ran none of its checks.
