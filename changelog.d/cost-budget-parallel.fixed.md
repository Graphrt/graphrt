- Cost and token budgets with model calls in parallel: each call holds what it
  may cost while it runs, and a call that does not fit in what the calls in
  flight leave waits for them instead of being made, so a parallel `iteration`
  passes `--max-cost-per-run` by at most one call (it passed it by every call
  in flight). The run's first call runs alone until its real cost is known,
  and an image now counts as about 1 000 tokens in the estimate before a call.
  Cargo feature `parallel-budget`, in the default builds and left out of the
  slim ones.
- When the budget stops a run, the items an `iteration` finished are reported
  in an `iteration_partial` progress event and printed with the failure
  (`partial` in `graphrt run -o json`) instead of being lost (also feature
  `parallel-budget`).
