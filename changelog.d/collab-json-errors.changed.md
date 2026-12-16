- Collaboration server: every error is the JSON `{"error": {"code",
  "message"}}`. Until now an unknown route, a wrong method, a body or query the
  server could not read and a WebSocket route called without an upgrade
  answered with plain text or an empty body. A version number in the path that
  is not a number is `404` (it was `400` in plain text).
