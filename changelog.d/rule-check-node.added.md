- `rule-check` node: declarative checks of values, such as the quality checks
  of a report's numbers. Each rule has an expression (`when`, Jinja2 syntax),
  a severity (`error`, `warning`, `info`), a message and an optional section,
  and `for_each` checks every item of a list. Outputs `flags`, `passed`,
  `errors`, `warnings`, `infos` and `notes`; `on_fail: error` fails the run on
  an error flag (kind `rule_check`). Cargo feature `rule-check` (default, not in
  the slim builds).
- A `forbid` or `require` list of `text-check` (and of `revise.checks` of the
  `llm` node) may mix written rules and selectors of computed lists, so fixed
  style rules and rules computed from the facts go in one list.
