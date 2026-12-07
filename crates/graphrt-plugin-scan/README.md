# graphrt-plugin-scan

Offline security scan of graphrt plugin archives (`.tar.gz`). One rule engine for three places: the scanner of the
plugin marketplace, `graphrt plugin check` on a publisher's machine and the CI of the first party plugins.

```rust
use graphrt_plugin_scan::{Options, Profile, Verdict, scan};

let report = scan(&tarball_bytes, &Options { profile: Profile::Publish, ..Options::default() });
if report.verdict == Verdict::Reject {
    eprintln!("{}", report.to_text());
}
let json = report.to_json()?;      // the stable record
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
| `archive.path_escape` | block | absolute path, `..`, `.` or empty segment, NUL, control character, backslash, drive letter (zip slip) |
| `archive.link` | block | symlink, hardlink, device or FIFO |
| `archive.duplicate` | block | a path twice, differing only in case, or inside a file |
| `archive.bomb` | block | a bound of `Limits` exceeded |
| `archive.layout` | block | not exactly one top level directory named like the plugin |
| `file.forbidden` | block | `.env*`, `.git`, `.npmrc`, `*.pem`, `*.key`, SSH key names |
| `file.binary` | block | ELF, PE, Mach-O, Java class, WebAssembly by content; `.node`, `.so`, `.dll`, `.jar` by name |
| `file.type_mismatch` | review | `.json` that is code, `.svg` with a script, an image that is an archive |
| `file.packed` | review | a 200 KB or larger script that is minified or encoded |
| `manifest.missing`, `manifest.invalid` | block | no manifest, not JSON, bad name or version |
| `manifest.runtime` | block | not a Node process plugin (community profile), flags, `env`, `inherit_env`, `cwd`, bad entrypoint |
| `manifest.text`, `manifest.permissions` | block | control, bidi or markup characters, length caps, bad permission values |
| `manifest.checksum` | block | a pinned sha256 that does not match the file |
| `manifest.injection` | review | text for the model that reads like an instruction to it |
| `secret.*` | block | a credential with a fixed format: AWS key pair, GitHub, Slack, Stripe, npm, Google, OpenAI, Anthropic, private key |
| `secret.generic` | review | a random looking value assigned to a name that says secret |
| `secret.example` | info | the documented example key or an obvious placeholder |
| `deps.no_lockfile`, `deps.no_integrity`, `deps.source` | block | dependencies that are not pinned to the npm registry with a sha512 hash |
| `deps.new_direct`, `deps.install_script` | review | a new direct dependency or major version, a new dependency with an install script (needs a baseline) |
| `code.download_exec` | block | network plus running code that is not a literal, or download, write, `chmod`, run |
| `code.eval` | block / review | `eval`, `Function`, `vm` of decoded or network data (block) or of a variable (review) |
| `code.dynamic_require` | block / review | `require(x)`, `import(x)`, `globalThis[x]`, `constructor.constructor`; block when the pieces spell `eval` or `child_process` |
| `code.native` | block | native addon, `process.dlopen` |
| `code.obfuscated` | block / review | many `_0x...` identifiers, block beside a string decoder |
| `code.fs_outside` | block / review | a path outside the plugin; block for a credential or browser profile path in a file that also uses the network |
| `code.exec`, `code.env_enum`, `code.net_host` | review | a shell command built from input, all of `process.env`, a public IP address |
| `code.install_hook` | review | `preinstall`, `install`, `postinstall` or `prepare` script |
| `code.unparsed`, `code.too_large` | review | a file the lexer could not follow or that is over `max_source_bytes` |
| `perm.*` | review / info | the manifest against what the code does (undeclared network, unused secrets, write outside) |
| `perm.increase` | review | with a baseline: a capability the last version did not have |

`block` for a pattern means it has almost no honest use in a plugin. A pattern with honest uses (spawning `ffmpeg`,
naming a host) is a recorded capability and only a growth of the capabilities is reviewed. Source files that the
entrypoint does not import (tests, dead files) do not add capabilities and their `review` findings are `info`; a `block`
still blocks.

## What is not here

Layer 3 of the design (ClamAV and YARA signatures) and the advisory part of layer 5 (OSV, `MAL-*`) need feeds and run
in the scanner service; the tree built with `node_modules` is scanned by the same crate with the `built-tree` profile
in CI. The analysis is lexical: it finds the cheap, mass and known attacks, not a determined author.

## Tests

`cargo test -p graphrt-plugin-scan` runs the synthetic corpus (`fixtures/corpus`, built in memory, regenerate with
`fixtures/generate_corpus.py`), the bounds and hostile input tests, and the parity test with the community manifest
rules of Graphrt/graphrt-plugins (`fixtures/parity`, the Node side is `fixtures/parity/run-node.mjs`).
`cargo run --release -p graphrt-plugin-scan --features testkit --example bench_corpus -- <plugins dir>` measures time.

Licensed under the Apache License, Version 2.0.
