- `graphrt bundle build` raises the bundle's `requires.graphrt` to the highest
  `min_graphrt_version` of the plugins it carries (`>=1.2.0`), so a host too
  old for one of them refuses the bundle before it loads a plugin. A plugin
  with an invalid `min_graphrt_version` is refused at build time.
- The mobile sample apps and their agent (`examples/mobile/agent.yaml`)
  declare `send_message` with the effect `send` instead of listing it in
  `require_approval`. They ask before sending as before.
