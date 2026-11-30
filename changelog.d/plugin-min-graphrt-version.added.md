- Plugin manifests: optional `min_graphrt_version` (`MAJOR.MINOR.PATCH`), the
  oldest graphrt that loads the plugin. An older graphrt refuses to load or
  install it and says which version it needs (`needs graphrt 1.2.0 or newer,
  this is graphrt 1.0.0`). A pre-release counts as older than its release.
  See `docs/plugin-manifest.md`.
