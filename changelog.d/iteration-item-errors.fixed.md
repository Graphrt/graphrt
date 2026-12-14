- `iteration`: a run no longer hides why items failed in `continue-on-error`
  and `remove-abnormal-output` mode. Each entry of the `errors` output now
  carries the item's `error_type` next to `index` and `error`, and
  `graphrt run -o json` lists the failures of a run that succeeded under
  `errors` (`node_id`, `frame`, `error_type`, `error`, `handled`); `-o text`
  prints them as warnings.
