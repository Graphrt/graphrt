- New crate `graphrt-util` with the small helpers that were copied between crates:
  hex, constant time comparison, HMAC-SHA256, `Retry-After` parsing and one factory
  for `reqwest` clients. The copies in the gateway, channel, console, collab, AWS,
  Azure, GCP, Fly, Kubernetes, files, skill, bundle, plugin scan, OpenTelemetry, MCP,
  image, RAG, HTTP and connect crates are gone. Behavior is unchanged. A hex string
  of a bundle key or signature now has to be hex digits only (a leading `+` in a
  pair was accepted before by accident).
