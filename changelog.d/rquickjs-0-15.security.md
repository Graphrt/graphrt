- `graphrt-code`: the JavaScript engine is rquickjs 0.15 (a quickjs-ng snapshot
  after 0.18.0), which fixes RUSTSEC-2026-0709: use after free and
  out-of-bounds bugs in the bundled QuickJS that untrusted `code` steps could
  reach, a possible escape from the sandbox. `graphrt-ffi` with `mobile-js`
  uses the same version. The time limit is checked between rounds of promise
  jobs, and a step that hit it fails with `timeout` even if its code handled
  the interrupt and returned a value afterwards.
