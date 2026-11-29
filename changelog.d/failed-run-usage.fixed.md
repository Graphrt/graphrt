- A run that its budget stopped, or whose agent failed after some model
  turns, reports the tokens it spent in `usage` (it reported 0). Every attempt
  of a retried node counts, so do nodes still running or finishing as the run
  stops, a node that paused (counted at the pause, so a run that then fails
  still has it, and not again when it finishes after the resume) and a node
  whose outputs could not be kept. `graphrt run`,
  `graphrt serve`, the gateway and run events carry it, so cost checks count
  what was paid for.
