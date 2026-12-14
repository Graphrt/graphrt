- `iteration`: `max_failed_ratio` (0 to 1) fails the node with error type
  `failed_ratio_exceeded` once the share of failed items is above it, so a
  `continue-on-error` iteration whose items all fail no longer succeeds. It
  stops as soon as the limit is out of reach and cancels the items still
  running.
