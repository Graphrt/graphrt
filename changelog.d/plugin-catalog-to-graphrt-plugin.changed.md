- The reading of a plugin catalog moved from `graphrt-cli` to the crates others use: `graphrt_plugin::catalog`
  (features `catalog-index` for the index format and plugin specs, `catalog` for the download with a size cap, the
  tar.gz extraction that refuses unsafe entries and the freshness of an index) and
  `graphrt_plugin::uv_environments::UvEnvironments` (feature `uv-environments`, the provider of Python environments
  built on a pinned `uv`). `graphrt_util::terminal_text` holds the text cleaning they print through. The paths
  `graphrt_cli::plugin_catalog::{index, fetch, archive, freshness}`, `graphrt_cli::plugin_env` and
  `graphrt_cli::terminal_text` still work, as re-exports, and the behaviour of the `graphrt` binary is the same.
