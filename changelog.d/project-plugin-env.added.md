- Project config (`graphrt.yaml`): `plugin_env` gives process plugins their
  settings by plugin name (`plugin_env: { pptx-template: { PPTX_TEMPLATE_OUTPUT_DIR: ./out } }`),
  so a project whose plugins read folders or limits from their environment
  runs with `graphrt run` alone. Items starting with `./`, `../` or `~/` are
  made absolute against the config's folder; each variable must be one the
  plugin's `permissions.env` asks for. Read by `run`, `serve`, `validate`,
  `inspect` and `plugin prepare`. `graphrt_cli::extensions::PluginOptions` and
  `PluginArgs` gained an `env` field (struct literals need it, or
  `..Default::default()`).
