- `graphrt plugin install <name>`: catalog entries with `platforms` (one
  tarball per `<os>-<arch>`, such as `linux-x64`, `darwin-arm64` or
  `win32-x64`, for plugins with native npm dependencies) install the build of
  the running platform, with the same sha256, size and https checks. A
  platform without a build is an error naming it and the platforms that have
  one, never a fallback to the top-level tarball. Entries without `platforms`
  install as before.
