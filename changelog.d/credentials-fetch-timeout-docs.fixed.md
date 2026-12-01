- `CachedCredentials`: the docs say the fetch timeout needs the `http` feature
  (it brings the Tokio timer) as well as a Tokio runtime. Without `http` a
  source that never answers is not cut short, and the timeout test of
  `graphrt-llm` no longer hangs in builds without default features.
