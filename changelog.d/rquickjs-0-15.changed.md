- `graphrt-code`: with rquickjs 0.15 an engine `InternalError` can no longer
  be caught by JavaScript `code`: running out of memory, a string grown too
  long (`s += s`) or `throw new InternalError(...)` now fail the step (kind
  `out_of_memory`, or `code_error` with the message without the
  `InternalError: ` prefix) instead of reaching a `catch`. A too long
  `"x".repeat(n)` now throws `RangeError: string too long` (was `invalid
  string length`). Number, date and JSON formatting, regular expressions and
  async ordering are unchanged.
