- docs/upgrading.md: the breaking changes from 0.6 to 1.0 with what to do
  about each, and the format version of every store (run store, gateway
  database, snapshots, memory, lessons, knowledge bases) with how stores of
  0.6 open in 1.0 and in 0.6 again.
- The run store directory (`--store DIR`) keeps its format in `DIR/format`,
  and the gateway database in SQLite's `user_version`. Stores of 0.6 have
  neither, read as format 1 and are marked when 1.0 opens them. A store of a
  newer format is refused (`upgrade graphrt to open it`) instead of being
  rewritten by an older build. Tests open stores written by the 0.6.5
  binaries on every change.
