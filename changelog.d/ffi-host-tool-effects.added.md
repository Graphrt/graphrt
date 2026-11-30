- Mobile SDK: native tools declare `effects` (`HostToolEffect`: read, write,
  send, pay), as plugin tools do. An agent asks the person before each call of
  a tool that sends or pays unless its `auto_approve` names it, and
  `PendingToolCall.effects` tells the app what a waiting call would do. The
  Kotlin and Swift `tool(...)` helpers take `effects`, and tools without them
  behave as before. See `docs/mobile.md`.
