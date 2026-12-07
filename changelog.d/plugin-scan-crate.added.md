- New crate `graphrt-plugin-scan`: an offline security scan of plugin archives
  (`.tar.gz`) with rules for the archive (zip slip, links, decompression bombs),
  the manifest, leaked secrets, dependencies in the lockfile and patterns in
  JavaScript, a capability model that finds what a new version adds to the last
  published one, and JSON, markdown and text reports. It reads only the bytes it is
  given, enforces every size and depth bound while reading and runs no plugin code.
