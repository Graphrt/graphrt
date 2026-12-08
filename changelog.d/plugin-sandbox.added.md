- Plugin sandbox. A process plugin declares what it needs in `permissions`:
  `domains` (hosts it may connect to), `fs` (`read` and `write` folders),
  `exec` (programs it may start) and `secret_names` (the only secrets it receives
  in plaintext). On Linux graphrt runs such a plugin confined with Landlock and
  seccomp (files, secrets and the environment of graphrt are enforced by the
  kernel), and its network goes through a local proxy that only tunnels the
  declared hosts. `domains` and `exec` are guards that keep an honest plugin to
  what it declared, not a security boundary against a hostile plugin. `--plugin-sandbox off|warn|enforce` (or
  `GRAPHRT_PLUGIN_SANDBOX`, default `warn`): `warn` confines the plugins that
  declare permissions and warns about the ones that declare nothing or that this
  host cannot confine (macOS, Windows, kernels without Landlock), `enforce` refuses them. Plugins that declare nothing keep working
  in `warn`. See `docs/plugin-sandbox.md`. Behind the `plugin-sandbox` feature
  (graphrt-plugin: `sandbox`), which the slim builds leave out: they refuse a
  manifest that uses the new keys as having unknown fields.
