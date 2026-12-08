# graphrt-plugin-scan

Offline security scan of graphrt plugin archives (`.tar.gz`). One rule engine for three places: the scanner of the
plugin marketplace, `graphrt plugin check` on a publisher's machine and the CI of the first party plugins.

```rust
use graphrt_plugin_scan::{Options, Profile, Verdict, scan};

let report = scan(&tarball_bytes, &Options { profile: Profile::Publish, ..Options::default() });
if report.verdict == Verdict::Reject {
    eprintln!("{}", report.to_text());
}
let json = report.to_json()?; // the stable record
let markdown = report.to_markdown(); // for a pull request comment
```

The input is the bytes of the archive. The crate opens no file, makes no network call and never runs plugin code.
The archive is untrusted, so every bound of `Limits` (size, unpacked size, compression ratio, entries, depth, size of
one file) is enforced while the archive is read. A report never fails: an archive that cannot be read is a report with
a `block` finding.

## Verdict

| Verdict | When |
|---------|------|
| `reject` | at least one `block` finding |
| `review` | a `review` finding, or the scan could not read everything (it is never `clean` then) |
| `clean` | nothing but `info` |

Whether a clean scan is also eligible for publishing without a human (publisher approved, no new capability, fresh
feeds) is decided by the service, which knows the publisher. This crate reports `permissions_added` against a
`baseline` of the last published version for it.

## Rules

| Code | Class | What |
|------|-------|------|
| `archive.malformed` | block | not one gzip member, bad tar header or checksum, unsupported entry type, data after the end marker |
| `archive.path_escape` | block | absolute path, `..`, `.` or empty segment, control, bidi or zero width character, backslash, drive letter (zip slip), and names Windows treats differently: a colon, a trailing dot or space, `CON`, `NUL`, `COM1` |
| `archive.link` | block | symlink, hardlink, device or FIFO |
| `archive.duplicate` | block | a path twice, or two that a case insensitive, normalising file system makes one (case, `café` written two ways, full width letters), or inside a file |
| `archive.bomb` | block | a bound of `Limits` exceeded |
| `archive.layout` | block | not exactly one top level directory named like the plugin |
| `file.forbidden` | block | `.env*`, `.git`, `.npmrc`, `*.pem`, `*.key`, SSH key names |
| `file.binary` | block | ELF, PE, Mach-O, Java class, WebAssembly by content, `.node`, `.so`, `.dll`, `.jar` by name |
| `file.type_mismatch` | review | `.json` that is code, `.svg` with a script, an image that is an archive |
| `file.packed` | review | a 200 KB or larger script that is minified or encoded |
| `file.dependencies` | review | a `node_modules` directory in a submission (its code is read all the same) |
| `file.nested_archive`, `file.unclassified` | review | an archive inside the archive, a kind of file the scan cannot read |
| `manifest.missing`, `manifest.invalid` | block | no manifest, not JSON, bad name or version |
| `manifest.runtime` | block | not a Node process plugin (community profile), flags, `env`, `inherit_env`, `cwd`, bad entrypoint |
| `manifest.text`, `manifest.permissions` | block | control, bidi or markup characters, length caps, bad permission values |
| `manifest.checksum` | block | a pinned sha256 that does not match the file |
| `manifest.markup` | review | `<` or `>` in a manifest text (placeholders and arrows are ordinary, the catalog escapes text). The Node rules reject it, the one place where the scan is more lenient |
| `manifest.injection`, `manifest.hidden_text` | review | any string of a node or tool that reads like an instruction to the model, or holds invisible characters |
| `secret.*` | block | a credential with a fixed format: AWS key pair, GitHub, Slack, Stripe, npm, Google, OpenAI, Anthropic, private key |
| `secret.generic` | review | a random looking value assigned to a name that says secret |
| `secret.example` | info | the documented example key or an obvious placeholder |
| `deps.no_lockfile`, `deps.no_integrity`, `deps.source` | block | dependencies that are not pinned to the npm registry with a sha512 hash |
| `deps.new_direct`, `deps.install_script` | review | a new direct dependency or major version, a new dependency with an install script (needs a baseline) |
| `code.download_exec` | block / review | network plus running code that is not a literal (`eval`, `Function`, `vm`, an import from a URL), `curl ... \| sh` in a command, download, write, `chmod` and run (review without the network) |
| `code.eval` | block / review | `eval`, `Function`, `vm`, `.constructor(...)` reached any way: block for decoded or network data, review for anything that is not a direct call with a literal |
| `code.dynamic_require` | block / review | `require` or `import` with a name that is not a constant, `require` used as a value, the global object used as a value, `module.require`, `process.mainModule`, the `module` package. Block when the name is built from pieces that spell `eval` or `child_process` |
| `code.native` | block | native addon, `process.dlopen` |
| `code.obfuscated` | block / review | many `_0x...` identifiers, block beside a string decoder |
| `code.dynamic_member`, `code.net_dynamic`, `code.reflection`, `code.worker` | review | a computed member on an object the file did not build, a network call to a destination that is not written in the code, `Reflect`, `Proxy`, `with`, prototypes, a worker |
| `file.invalid`, `file.type_mismatch` | review | JSON that does not parse, data that is not what its name says |
| `code.fs_outside` | block / review | a path outside the plugin, block for a credential or browser profile path in a file that also uses the network |
| `code.exec`, `code.env_enum`, `code.net_host` | review | a shell command built from input, `process.env` copied or iterated (passing it on is info), an IP address in any spelling or a host with non ASCII characters |
| `code.builtin`, `deps.unanalysed` | review | an import of a module of Node that is not on the safe list, an import of a package (the scan does not read what a dependency does) |
| `code.process`, `code.global` | review | a member of `process` that is not on the list of safe ones, a global name that is not declared, not on the list of safe ones and not judged by a rule of its own |
| `code.import_missing` | review | a relative, absolute or `file:` import that is not a file of the archive: the plugin can write that file while it runs and load it |
| `code.server` | review | `createServer`, `listen`, `new Server`, `WebSocketServer`: a server takes connections from outside |
| `code.indirect` | review | a sensitive binding or a module value that is used other than as the callee of a judged call (see below) |
| `scan.budget` | review | the work budget or a bound on the names a scan keeps was spent: the scan is not complete |
| `code.install_hook` | review | `preinstall`, `install`, `postinstall` or `prepare` script |
| `code.unparsed`, `code.too_large` | review | a file that does not parse or is over `max_source_bytes`: what it does is not known |
| `perm.*` | review / info | the manifest against what the code does (undeclared network, unused secrets, write outside) |
| `perm.increase` | review | with a baseline: a capability the last version did not have |

`block` for a pattern means it has almost no honest use in a plugin. A pattern with honest uses (spawning `ffmpeg`,
naming a host) is a recorded capability and only a growth of the capabilities is reviewed. What the scan cannot be
sure of is never clean: a file that does not parse, a module name that is not a constant, `eval` reached by an alias,
a kind of file it cannot read are all `review`.

## What `clean` means

`clean` is given only when everything in the archive is inside what the scan understands. The scan does not try to
understand tricks and conclude that they are harmless. It lists what it can prove, and what is not proven is `review`.

What a `clean` verdict says:

- Every file is JavaScript or TypeScript that parsed, JSON that parsed, or data whose form was checked (an image has
  the magic bytes of its type, a text file is UTF-8 without NUL bytes). A file of any other kind, a file that does not
  parse, a file that is too big to read, an archive inside the archive: `review`.
- A file that a `require` or `import` names is code whatever its extension (Node runs `.txt` as JavaScript). It is
  parsed as a script first and as a module second, because CommonJS allows what a module does not.
- Strings are folded only for literals and their concatenation. `substring`, `fromCharCode`, `atob`, `join`, a template
  with an expression are not computed, so what they build is unknown, never "harmless".
- One rule covers the bindings that run a program, run or load code, or talk to the network (the list is explicit,
  `SENSITIVE_MODULES` and `SENSITIVE_GLOBALS` in `src/code.rs`): `child_process`, `worker_threads`, `cluster`, `vm`,
  `module`, `inspector`, `repl`, `v8`, `wasi`, `http`, `https`, `http2`, `net`, `tls`, `dgram`, `dns`, `undici`,
  `node-fetch`, `axios`, `got`, `superagent`, `needle`, `ky`, `request`, `cross-fetch`, `ws`, and the globals `fetch`,
  `XMLHttpRequest`, `WebSocket`, `EventSource`. A name bound by importing one of the modules (the module, or a member of
  it, under any local name) or one of the globals is judged only as the callee of a call. Any other reference is
  `review` (`code.indirect`): read and stored, passed as an argument, `.call`, `.apply`, `.bind`, a sequence
  `(0, f)(x)`, an optional call `f?.(x)`, held in an array or an object, destructured again, exported. The same holds
  for the value of such a module before it has a name: what `require`, `import()` or `getBuiltinModule` returns is
  judged only when it is bound to a name by a declaration (`const cp = require(...)`, `const { spawn } = await
  import(...)`) or used at once as the object of a call (`require('child_process').spawn(x)`). Anywhere else
  (`module.exports = require(...)`, `exports.x = ...`, `export default () => process.getBuiltinModule(...)`, `export
  { spawn } from ...`, `export * from ...`, `export const x = await import(...)`, `global.x = ...`, a return, an
  argument) the file hands the module on to code this file cannot see, so the file is `review`. A class of one of the
  modules that makes an object used afterwards (`new net.Socket().connect(host)`) is not judged as a callee either (the
  data classes `BlockList` and `SocketAddress` are). A member with a constant key (`cp['exec'](x)`) is the same member
  as `cp.exec(x)`, by one function. `tests/indirect_use.rs` checks the rule as a property over every binding and every
  form (more than a thousand combinations): none is clean.
- The modules of Node are a closed list, not a list of the dangerous ones. `fs`, `path`, `url`, `util`, `crypto`, `os`,
  `zlib`, `events`, `stream`, `buffer`, `string_decoder`, `assert`, `timers`, `perf_hooks`, `readline`, `querystring`
  (and their `/promises`, `/posix`, `/web` and similar subpaths named in `SAFE_MODULES`) are safe. The modules above
  are judged where they are called. Every other module of Node, `node:`-only ones (`test`, `sqlite`, `sea`, `quic`) and
  the ones Node adds later included, is `review` (`code.builtin`). `process` is not safe: a named import from it
  (`dlopen`, `binding`, `getBuiltinModule`, `_linkedBinding`) is read as `process.x`. A bare name that is not a module of
  Node, a package, is `review` (`deps.unanalysed`): the scan does not read a dependency, so a file that calls one is not
  proven safe. A plugin that uses packages is always reviewed, and a later change will let a file that did not change
  keep the approval of the version a person approved.
- The objects of the runtime are judged by a list of what is safe, never by a list of what is dangerous, so a member
  that Node adds later is not clean by default (`process.execve` was one):
  - `process`: `env`, `argv`, `argv0`, `execArgv`, `execPath`, `cwd`, `platform`, `arch`, `version`, `versions`,
    `release`, `title`, `pid`, `ppid`, `exit`, `exitCode`, `stdout`, `stderr`, `stdin`, `on`, `once`, `off`,
    `removeListener`, `emit`, `nextTick`, `hrtime`, `uptime`, `memoryUsage`, `cpuUsage`, `emitWarning`, `send`,
    `connected`, `getuid` (`PROCESS_SAFE`). Any other member (`execve`, `kill`, `report`, `abort`, `setuid`,
    `loadEnvFile`, `binding`, `dlopen`, ...) is `review` (`code.process`), `dlopen` is `block`. It holds for a name
    imported from `node:process`, a destructuring, `globalThis.process`, and a name bound to the module.
  - CommonJS: `module.exports`, `exports`, `require(literal)` and `require.resolve(literal)` are safe. Any other member of
    `module` or `require` (`_compile`, `load`, `extensions`, `cache`, `main`, `parent`, `children`, `constructor`) and
    `module` or `arguments` of the top of a file used as a value is `review`.
  - Globals: a name that the file does not declare must be on `GLOBAL_SAFE` (the language, `Buffer`, `URL`, timers,
    web streams, `crypto`, ...) or have a rule of its own (`fetch`, `process`, `eval`, `Worker`, `WebAssembly`, ...).
    Anything else (`Deno`, `Bun`, `navigator`, `localStorage`, `BroadcastChannel`, a global Node adds later) is `review`
    (`code.global`). It holds for `globalThis.name` and a destructuring of `globalThis` too. Types are not read.
- No scope analysis, one rule: declaring again a name the scan judges (`module`, `require`, `exports`, `__filename`,
  `__dirname`, `process`, `globalThis`, `global`, and every name on the lists of safe globals or with a rule of their
  own) anywhere in a file, as a parameter, `let` of another block, `catch`, class or function, is `review`
  (`code.shadow`), and the set of names a file declares is never used to free a use of those names: `module._compile`
  is judged whatever the file declares. An import of the name is not a declaration of this kind. When the file declares
  `module` or `require` too, a use of its members is `review` and not the way to `block` (an ordinary variable called
  `module` is a spelling some code uses).
- An import or `require` of a file that is not in the archive (after the extensions and the index of a directory), an
  absolute path or a `file:` URL is `review` (`code.import_missing`) and counts as code that is not written in the
  archive: the plugin can write the file while it runs, from its input or from the network, and load it.
- A write (`writeFile`, `appendFile`, `copyFile`, `rename`, ...) to a path built with the name of a startup or shell
  configuration file (`.bashrc`, `.zshrc`, `.profile`, `authorized_keys`, `LaunchAgents`, `.git/hooks`, `.npmrc`,
  `.gitconfig`, ...), whatever else builds the path, is `review` (`code.fs_outside`).
- A server (`createServer`, `listen`, `new Server`, `WebSocketServer`) is `review`: it takes connections from outside
  and can answer them with a file of the plugin.
- Every program a plugin starts by name is a capability (`commands` in the capabilities, so a plugin that starts
  `docker` where it started `ffmpeg` shows a difference), and `*` stands for a command that is not a literal. Some
  programs are `review` whatever the arguments: interpreters, network tools, programs that change the system, handle
  credentials or move data to a service (`rm`, `docker`, `sudo`, `launchctl`, `certutil`, `aws`, `osascript`).
- Every literal path that is not inside the plugin is `fs.outside` and `review`: absolute (except `/tmp`), going up with
  `..`, a `file:` URL, a home directory, a Windows drive with either slash, a share, and `process.chdir`.
- Every route to `eval`, `Function`, `require`, the global object, `process` or the module loader that is not a direct
  call with a literal is `review`: `(0, eval)`, aliases, `.constructor` read, `Reflect`, `Proxy`, `with`, prototypes,
  `getBuiltinModule`, `createRequire`, `import(x)`, `data:` and `blob:` modules. A worker, a `vm` module, `new Function`,
  a command that is not a literal, an interpreter or a flag that hands it code (`node -e`, `sh -c`), and a network tool
  are always at least `review`.
- `object[name]` with a name that is not a constant, on an object the file did not build, is `review`
  (`code.dynamic_member`).
- A call to the network whose destination is not a URL or host written in the code is `review` (`code.net_dynamic`).
  Every string that is a host name is a domain when the file uses the network, so a host in an option, a constant or a
  setter is counted.
- A test is set aside (its `review` findings are `info`, its capabilities are not counted) only when no file that runs
  with the plugin can load code that is not written in it. A `block` is never set aside.

What `clean` does not say: the plugin is safe. The scan reads one archive and runs nothing. It cannot see what an
imported dependency does (the lockfile is checked, `node_modules` is not part of a submission, and a file that imports
a package is `review` for that reason), what a program
that the plugin starts by name does, what a destination the code writes does with the data, or what a literal command
line means (`spawn('curl', ...)` is flagged, `spawn('mytool', ...)` is a capability). It does not look for malware
signatures (ClamAV, YARA) or advisories (OSV): those are the service. A clean verdict means "the scan has nothing to
point at", and the capabilities in the report, set against the last published version, are what a person looks at.

## The work of a scan is bounded

The parser is linear. The rules look at some subtrees more than once, and a hostile file is built to make that
expensive (nested calls took 47 s in 12 files of 262 KB). A call looks at no more than a bounded number of nodes of its
arguments, and a scan has a work budget in syntax tree nodes (`Limits::max_ast_nodes`, 300 million, which is a few
seconds) and a time limit (`max_scan_millis`, 90 s). When one is spent the file being read is reported and left, so is
every file after it, with the finding `scan.budget`, `review` and `complete = false`. It is a report, not a failure, so
the service has a record. The search for the secret next to an AWS key id has its own budget (`secret.incomplete`) and
does not stop the search for other secrets in the file.

The sets a scan keeps are bounded for the whole scan as well: distinct host names (`Limits::max_domains`, 10 000),
environment variable names (2 000), program names (500) and strings that can name a file (500 000). A hostile archive
with millions of different host names took 18 s and 1.5 GB and made a report of 86 MiB. Past a bound the names are no
longer kept (and no longer looked for), the finding is `scan.budget`, `review`, `complete = false`, and the report stays
small (one million names: under 2 s and 190 MB in a release build).

The parser catches a panic of its own thread. That works when the crate is built with `panic = "unwind"` (the default
and what `min-size` keeps). With `panic = "abort"` a panic of the parser ends the process, so a service that uses the
crate that way has to treat a missing report as not clean.

## How the code is read

The JavaScript is parsed with `oxc_parser` (the syntax tree, not text), so comments, strings, templates, regular
expressions, unicode escapes and odd white space mean what they mean to Node. Every file the runtime can load is read:
all source files, `node_modules` when it is there, files a `require` or `import` names, files of no known kind that a
string names, and `data:` modules. The parser needs stack in proportion to what it reads, so it runs on a thread with
that stack and `max_source_bytes` is 256 KiB (the biggest official file is 44 KiB). A parser panic or a thread that
cannot start is a `review`.

## The report and what is planned for it

The report is JSON with `schema`, `ruleset`, `sha256` of the archive, `verdict`, `complete`, `findings` (each with
`code`, `class`, `file`, `line`, `message`), `capabilities`, `permissions_added`, `stats` and `files`. It only grows: a field is
added with `#[serde(default)]` so that older reports still read, and `schema` changes only when a field is removed or
means something else. A reader ignores fields it does not know.

`files` has one entry per file of the archive, by path: `path`, `sha256` of its bytes, `bytes`, `class` (`source`, `json`,
`data`, `binary`, `other`: how the scan read it), `findings` (the indices into `findings` of the findings whose `file` is
that path), `fields` (for the manifest and a `package.json`: each top level field and the sha256 of its value) and
`inert` (the file is not code and nothing can name it as code). A report made before this field existed has no `files`
and reads as an empty list.

### What `compare` answers

`compare(approved, approved_sha256, new)` answers one narrow question: **does this update change only code that was
proven to be in the safe subset the scan understands, and version numbers?** It does not say the plugin is safe, it does
not say what the code does with files that did not change, and it does not replace a person for a version that is
different in any other way. `Comparison::eligible` says yes, and `reasons` say why not, one sentence per file.

It is a list of what may change, the same posture as the code rules. Every file that changed, is new or was removed is
in one of four classes, and anything else is not eligible:

1. A source file that read clean (no finding above `info`). The capabilities, domains, commands and dependencies of
   the new version are each a subset of the approved one (`added()` is empty). And only in a plugin without a dynamic
   sink: if the approved report or the new one has a finding above `info` that is not on the safe list
   (`SAFE_FINDING_CODES`: environment listing, paths outside the plugin, permissions the manifest does not match,
   generic secrets, manifest text), then code takes a command, a destination, a path or a module from a value that
   is not a literal, and a constant in any source file, changed, can fill it. No source file of such a plugin may
   change or be added. A code that is not on the safe list, a new one included, counts as a sink. The way to the
   automatic path for a change of code is a plugin whose sinks are all literal.
2. The manifest, compared field by field after parsing: only `version` may change. A new field, a removed field, the
   entrypoint (`args`), `nodes`, `tools`, `permissions`, the text the model reads, `runtime`: not eligible.
3. A `package.json`, compared field by field: only `version` may change (`dependencies`, `imports`, `exports`, `main`,
   `type`, `scripts`, `bin`, `overrides` and every other field: not eligible).
   The `version` of the manifest and of a `package.json` has to be a strict semantic version (`major.minor.patch` of
   numbers without leading zeros, then `-prerelease` and `+build` of `[0-9A-Za-z.-]`, ASCII, at most 64 characters), and
   it has to be higher than the approved one (the build metadata does not count). The manifest check of the scan
   refuses any other `version` too.
4. A plain document of a closed list (`README`, `CHANGELOG`, `LICENSE` at the root, as `md`, `txt` or without an
   extension) that no string of the code or of a `package.json` names, that no import loads, in a plugin where no
   file can load code that is not written in it and no file reads files from a path that is not a literal (`readFile`,
   `readdir`, `glob`, `open`, or a package, whose code can do the same), in the approved version as well as in the new
   one. The text of a document is held to the rules of the manifest: control, bidi and zero width characters
   (`manifest.hidden_text`) and phrases aimed at the model (`manifest.injection`) are findings, and every host or
   address a changed or new document names (in a URL, a link or bare) has to be one the approved version named, in
   its code or in a document (`FileReport.domains`).

Not eligible, for a file that changed, is new or was removed: the lockfile in any form (the whole content is
compared, not the names of the top level packages), JSON, YAML, text, data, `wasm`, binaries, a file that was removed,
a file that is read in another class than before (`payload.txt` was data and a changed file loads it now). The
reason is that a file that code reads is an input of that code: the domain in `config.json`, the program in
`tools.json` and the `imports` of `package.json` are not literals of the code, and the scan cannot see them
change the capabilities.

A file with the same sha256 and the same class as in the approved version inherits the approval, and so do the findings
it had then (a finding the approved report did not have, because the rules grew, is not inherited). A finding about no
file (the layout, the lockfile against the manifest) has to be in the approved report too.

The approved report is checked before it is trusted, and a report that fails is not eligible: the layout (`schema`) and
the rules (`ruleset`) are known and not older than `MIN_APPROVED_SCHEMA` and `MIN_APPROVED_RULESET`, the sha256 of the
report is the one of the approved archive that the caller holds (`approved_sha256`), the scan was complete and did not
reject, and the findings and the file records agree (each index points at a finding about that file, each finding
about a file is listed by it, each path once). The report of the new version is checked the same way and must have been
made by the scan of today. The function does not know that the approved report was approved by a person: the caller
hands it the report of a version a person approved, and nothing else.

## What is not here

Layer 3 of the design (ClamAV and YARA signatures) and the advisory part of layer 5 (OSV, `MAL-*`) need feeds and run
in the scanner service; the tree built with `node_modules` is scanned by the same crate with the `built-tree` profile
in CI. Static analysis cannot prove code safe: it finds the cheap, mass and known attacks, not a determined author. Dynamic dispatch the scan cannot follow (`obj[name](x)` on a plain object, a value built at run time) is the limit, and the runtime sandbox is the answer to it.

## Tests

`cargo test -p graphrt-plugin-scan` runs the synthetic corpus (`fixtures/corpus`, built in memory, regenerate with
`fixtures/generate_corpus.py`), the bounds and hostile input tests, and the parity test with the community manifest
rules of Graphrt/graphrt-plugins (`fixtures/parity`, the Node side is `fixtures/parity/run-node.mjs`).
`cargo run --release -p graphrt-plugin-scan --features testkit --example bench_corpus -- <plugins dir>` measures time.

Licensed under the Apache License, Version 2.0.

## Public suffix list

Registered domains (`slack.com` for `api.slack.com`, `evil.s3.amazonaws.com` kept whole) come from the public suffix
list with its private section, embedded deflated in `data/public_suffix_rules.txt.gz` (45 KiB). The text next to it is
the `rules.txt` of the `psl` crate 2.1.274 (data of publicsuffix.org, MPL-2.0). The tests compare the matcher with that
crate for every rule and check that the deflated copy is the text, so updating the list is: replace the text, deflate
it with `gzip -9n`, bump the `psl` dev dependency.
