- docs/stability.md: which surfaces are stable from 1.0 (workflow format 1,
  bundles, plugin manifest 1, `run`, `serve`, `validate`, `bundle`, the runs
  API of `serve`, the crates `graphrt-core`, `graphrt-llm`,
  `graphrt-plugin-sdk` and `graphrt-bundle`) and which are preview and may
  change in a minor release. Preview docs say so at the top, internal crates
  in their README.
- `docs/schemas/serve-v1.openapi.json`: OpenAPI 3.1 of the stable HTTP routes
  of `graphrt serve`, checked against the router by a test.
- The release workflow runs `cargo semver-checks` on the public crates before
  anything is published.
