- **Breaking:** an `agent` node asks for approval (pause kind
  `tool_approval`) before calling a tool that declares a `send` or `pay`
  effect, without it being listed in `require_approval`. Name the tool in
  `auto_approve` to keep it running without a person. Tools without `effects`
  behave as before.
- **Breaking (Rust):** `graphrt_core::tool::ToolSpec` has a new field
  `effects`. Build specs with `ToolSpec::new(name, description, parameters)`
  (and `with_effects`) or add `effects: Vec::new()` to struct literals.
