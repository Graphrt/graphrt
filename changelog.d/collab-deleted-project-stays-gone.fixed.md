- `graphrt collab`: a project that was open while it or its workspace was deleted is no longer
  written back to disk. Up to 2.2.0 the room was saved once more when it closed about 30
  seconds later (an automatic version and `state.bin`), and an edit a session still sent was
  stored, so `workspaces/<ws>/projects/<project>/` came back without its workspace. Now a
  deleted project's room writes nothing into its folder, whoever still has it open, also
  when the server stops in between. A room that is only closed (idle, rename, shutdown) still
  saves its last state. To remove the folders an earlier version left behind, run
  `graphrt collab cleanup --config collab.yaml --dry-run`, then without `--dry-run`: it
  removes only folders `workspaces/ws_...` with no `workspace.json` in which nothing changed
  for a day (see docs/collab.md, Operations).
