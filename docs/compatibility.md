# Compatibility

Graphrt is several pieces from several repositories. This page says which
versions work together today, what changes at 1.0, and which surfaces are
stable.

## Versions today

| Piece | Where | Version | Follows |
| --- | --- | --- | --- |
| Runtime: crates, `graphrt` CLI, release binaries | this repository, crates.io, GitHub Releases | 2.2.0 | itself |
| Container images (agent, gateway, collab) | `ghcr.io/graphrt/graphrt` | 2.2.0 | the runtime tag |
| Browser package | npm `@graphrt-dev/graphrt` (`web/`) | 2.2.0 | the runtime tag |
| Mobile SDK | Android AAR on Maven, Swift package | 2.2.0 | the runtime tag |
| Plugin SDK for TypeScript and Python | `graphrt-plugin` (`sdk/typescript`, `sdk/python`) | 0.2.0 on npm and PyPI (1.0.0 is in the repository and not published yet) | its own number, published by `sdk-publish.yml` |
| Graphrt Desktop | Graphrt/graphrt-builder-desktop | 0.4.13 | its own number |
| Plugins | Graphrt/graphrt-plugins, one version per plugin | per plugin | its own number |

How the pieces depend on each other:

- **Desktop** builds against the graphrt crates pinned to a release tag (all
  crates share the same `tag` in `src-tauri/Cargo.toml`, `v2.1.1` in Desktop
  0.4.13), and downloads one pinned `graphrt` CLI release (with checksums) for
  **Put it online** (`scripts/graphrt-cli-version`, 2.1.1 in Desktop 0.4.13).
- **Plugins** declare `protocol_version: 1` in `graphrt-plugin.json`. Every
  runtime release since the format was frozen loads them (see
  [plugin-manifest.md](plugin-manifest.md#compatibility-policy)). The catalog
  says which Desktop a plugin needs with `min_app_version` on its entry. From
  0.7.0 a manifest names the oldest graphrt it needs with `min_graphrt_version`
  (`MAJOR.MINOR.PATCH`), and an older runtime refuses it with both versions in
  the error (see
  [plugin-manifest.md](plugin-manifest.md#minimum-graphrt-version)).
- **Bundles** (`.grt`) carry their format version (`format_version: 1`) and
  the runtime version they need (see
  [bundles.md](bundles.md#requirements-and-compatibility)).
- **The plugin SDK** writes manifests and speaks the plugin protocol. Any SDK
  release that writes `protocol_version: 1` works with any runtime that loads
  version 1.

## At 1.0

Decided for the 1.0 release:

| Piece | At 1.0 |
| --- | --- |
| Runtime, images, browser package, mobile SDK | 1.0.0, from the tag `v1.0.0` |
| Plugin SDK (`graphrt-plugin`, TypeScript and Python) | 1.0.0, from its own release: a change of the version in `sdk/` on main publishes it to npm and PyPI, and no runtime release is involved |
| Desktop | Pins the graphrt crates to the tag `v1.0.0` instead of a commit of `main`, and downloads the 1.0.0 CLI |
| Plugins | The manifest names the minimum graphrt each plugin needs (`min_graphrt_version`), the catalog copies it next to `min_app_version`, and a plugin is checked against 1.0 before it is listed for it |

What to change when you move from 0.6, and how the stores of 0.6 open in 1.0,
is in [upgrading.md](upgrading.md).

Within 1.x, minor and patch releases of the runtime and the SDK are
independent: both speak plugin manifest v1, so any 1.x runtime loads what any
1.x SDK writes, and every plugin whose minimum is at or below it.

2.0.0 is a major release for one change of the Rust API only (`AgentConfig` of
`graphrt-llm` cannot be built with a struct literal, see
[upgrading.md](upgrading.md)). What this page and [stability.md](stability.md)
promise for 1.x holds for 2.x too: a 2.x runtime loads what any 1.x SDK writes,
runs bundles and plugins built for 1.x, and opens every store a 1.x build opens.

## Stable and preview surfaces

From 1.0, a stable surface changes in a backward compatible way only, and a
breaking change needs a major release. A preview surface may change in a minor
release. Stable: the workflow format v1, the bundle format, the plugin manifest
v1, the commands `run`, `serve`, `validate`, `bundle`, `eval`, `nodes`, `schema`,
`inspect`, `plugin`, `skill`, `learn`, `memory` and `kb`, the HTTP API of
`graphrt serve` that the [OpenAPI file](schemas/serve-v1.openapi.json) lists
(runs, knowledge base, workspace files, conversations, devices, approvals,
webhooks, memory, skills and self learning), the gateway (with its active/passive HA and Prometheus metrics), its providers, the formats on disk of the run store, gateway store, memory, lessons, skills and the collaboration server ([disk-formats.md](disk-formats.md)), the HTTP API and sync protocol of the collaboration server ([OpenAPI](schemas/collab-v1.openapi.json)), the WebAssembly plugin ABI version 1, direct deploys to Fly, Cloud Run and
Lambda (`graphrt deploy --direct` and its JSON Lines) and the
crates `graphrt-core`, `graphrt-llm`, `graphrt-plugin-sdk`, `graphrt-bundle` and
`graphrt-cli`. Preview: direct deploys with `--schedule`, `--channel`, `--push` or Python plugins, channels, the console, the
monitoring and chat pages, Web Push, knowledge sources, the Azure provider, the
the collaboration server's sign in with an identity provider, invite page, plugin
services and `graphrt collab` command with its config, the mobile SDK and the Rust
guest SDK for WebAssembly, and everything else not listed as stable.

Across versions of the pieces:

- **Stores.** Any 1.x build opens a store written by 0.6.5 or later, and refuses
  one written by a newer format instead of reading it partly. The collaboration
  server's data directory follows the same rule from the release after 0.18, back
  to what the 0.18 server wrote.
- **WebAssembly modules.** A module built for ABI 1 by an older SDK loads and
  runs in any 1.x host, and a module that needs a newer ABI is refused with both
  versions in the error.

The full list, what each guarantee covers and how releases check it are in
[stability.md](stability.md).

## Supported versions

Which releases get fixes is in [SECURITY.md](../SECURITY.md#supported-versions):
the latest release line receives fixes, as patch releases. Older lines get no
further releases. SECURITY.md names the current line and the version to move to.
