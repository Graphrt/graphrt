- Plugin manifests: `permissions.exec` takes folders as `permissions.fs` has them (`${NAME}`,
  `${NAME}/sub`, a path inside the plugin folder) and a `*` for part of one folder name
  (`${NAME}/chromium*-*`), so a browser in a versioned folder (`chromium-1255`) can be named.
  A variable that is not set, or a pattern that matches nothing, grants nothing.
- `graphrt plugin list` warns when a plugin with `display` can reach the abstract Unix sockets
  of the machine (no network namespace: `network: true`, no bubblewrap or the guard level).
