- Plugin manifests: optional `effects` on each tool (`read`, `write`, `send`,
  `pay`), also accepted from `initialize` and the Python, TypeScript and Rust
  plugin SDKs. The host keeps every effect the manifest declares. An `agent`
  node lists the effects of each call that waits for approval.
- `agent` node: `auto_approve` names the `send` and `pay` tools that run
  without a person.
