- `graphrt plugin install`: `--approve-permissions="<line>"` (repeatable) approves only the
  lines it names, as the refusal prints them, and an update that adds any other line still
  stops. `--approve-permissions` alone approves every line as before.
- An installed plugin whose folder was changed outside `graphrt plugin install` (copied over,
  pulled, installed by another program) to ask for more permissions than were approved is not
  loaded, and `graphrt plugin list` says what it adds. `graphrt plugin approve NAME [LINE]...`
  approves it.
