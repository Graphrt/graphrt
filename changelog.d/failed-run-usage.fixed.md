- A run that its budget stopped, or whose agent failed after some model
  turns, reports the tokens it spent in `usage` (it reported 0). `graphrt
  run`, `graphrt serve`, the gateway and run events carry it, so cost checks
  count what was paid for.
