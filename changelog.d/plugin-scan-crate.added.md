- New crate `graphrt-plugin-scan`: an offline security scan of plugin archives
  (`.tar.gz`) with rules for the archive (zip slip, links, decompression bombs,
  names that collide on Windows and macOS), the manifest, leaked secrets,
  dependencies in the lockfile and patterns in JavaScript. The code is read with a
  real parser (oxc), strings are folded, and what the scan cannot be sure of
  (a file that does not parse, a computed module name, `eval` reached by an alias,
  a file kind it cannot read) is a review finding and never clean. It computes what
  a new version adds to the last published one, and writes JSON, markdown and text
  reports. It reads only the bytes it is given, enforces every size and depth bound
  while reading and runs no plugin code.
