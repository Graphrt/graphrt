- `delay` node: waits before the run goes on, a fixed number of `seconds` or a
  new random pick between `min_seconds` and `max_seconds` each time it runs
  (a pause between the messages of a loop). Each value is a number up to a day
  or a template, so a run input can set it. Outputs `waited_ms` and
  `waited_seconds`. Cargo feature `delay` of `graphrt-core`, in the default
  CLI; the slim builds leave it out.
