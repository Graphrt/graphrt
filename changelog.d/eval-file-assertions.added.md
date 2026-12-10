- `graphrt eval`: `file: PATH` on any assertion tests a file the workflow writes (a CSV, a
  report, a JSON summary) instead of its output. The path is relative to the eval file and may
  use test variables. A missing file, or one last changed before the run started, fails the
  assertion, a `not-` one too.
