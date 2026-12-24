- `graphrt-code`: the JavaScript engine is rquickjs 0.15 (a quickjs-ng snapshot after 0.18.0), which
  fixes RUSTSEC-2026-0709: use after free and out-of-bounds bugs in the bundled
  QuickJS that untrusted `code` steps could reach, a possible escape from the
  sandbox. Number, date and JSON formatting, error messages, regular expressions
  and async behaviour are unchanged. `graphrt-ffi` with `mobile-js` uses the same
  version.
