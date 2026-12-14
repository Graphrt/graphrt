- Plugin manifests: `permissions.display: true` lets a sandboxed process plugin
  talk to the display server of the session graphrt runs in (the X11 socket
  `$DISPLAY` names, its authority file, or the Wayland socket), so a headed
  browser can open its window. With bubblewrap the plugin also gets a `/proc`
  of its own (the programs it starts can read their own entry) and no host
  abstract sockets. On kernels without Landlock 9 it is a guard, `--plugin-sandbox
  enforce` refuses it unless `--plugin-sandbox-level guard`, and `plugin list`
  says what it costs. A version that adds `display` asks for approval like any new
  permission. See `docs/plugin-sandbox.md#windows-display`.
