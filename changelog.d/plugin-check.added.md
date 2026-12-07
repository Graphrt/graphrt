- `graphrt plugin check <folder or .tar.gz>` scans a plugin offline with the
  rules of the plugin marketplace (archive, manifest, leaked secrets, lockfile,
  patterns in the JavaScript) and prints the findings as text, JSON or markdown.
  A folder is packed the way `graphrt plugin publish` packs it. `--baseline`
  reports what a version adds to the last published one, `--write-baseline`
  saves what a version can do, `--strict` also fails on findings a reviewer
  would read. Exit code 1 when a `block` finding rejects the plugin. Behind the
  `plugin-check` feature, which the slim builds leave out.
