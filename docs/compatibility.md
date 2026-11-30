# Compatibility

Graphrt is several pieces released from several repositories. This page says
which versions work together today, what changes at 1.0, and which surfaces
are stable.

## Versions today

| Piece | Where | Version | Follows |
| --- | --- | --- | --- |
| Runtime: crates, `graphrt` CLI, release binaries | this repository, crates.io, GitHub Releases | 0.6.5 | itself |
| Container images (agent, gateway, collab) | `ghcr.io/graphrt/graphrt` | 0.6.5 | the runtime tag |
| Browser package | npm `@graphrt-dev/graphrt` (`web/`) | 0.6.5 | the runtime tag |
| Mobile SDK | Android AAR on Maven, Swift package | 0.6.5 | the runtime tag |
| Plugin SDK for TypeScript and Python | `graphrt-plugin` (`sdk/typescript`, `sdk/python`) | 0.2.0 | its own number |
| Graphrt Desktop | Graphrt/graphrt-builder-desktop | 0.2.1 | its own number |
| Plugins | Graphrt/graphrt-plugins, one version per plugin | per plugin | its own number |

How the pieces depend on each other:

- **Desktop** builds against the graphrt crates pinned to one commit of
  `main` (all crates share the same `rev` in `src-tauri/Cargo.toml`), and
  downloads one pinned `graphrt` CLI release (with checksums) for
  **Put it online** (`scripts/graphrt-cli-version`, 0.6.4 in Desktop 0.2.1).
- **Plugins** declare `protocol_version: 1` in `graphrt-plugin.json`. Every
  runtime release since the format was frozen loads them (see
  [plugin-manifest.md](plugin-manifest.md#compatibility-policy)). The catalog
  says which Desktop a plugin needs with `min_app_version` on its entry.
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
| Plugin SDK (`graphrt-plugin`, TypeScript and Python) | 1.0.0, released together with the runtime |
| Desktop | Pins the graphrt crates to the tag `v1.0.0` instead of a commit of `main`, and downloads the 1.0.0 CLI |
| Plugins | The catalog names the minimum graphrt each plugin needs, next to `min_app_version`, and a plugin is checked against 1.0 before it is listed for it |

Within 1.x, minor and patch releases of the runtime and the SDK are
independent: both speak plugin manifest v1, so any 1.x runtime loads what any
1.x SDK writes, and every plugin whose minimum is at or below it.

## Stable and preview surfaces

From 1.0, a stable surface changes in a backward compatible way only. A
breaking change needs a major release and is listed in
[CHANGELOG.md](../CHANGELOG.md) and the upgrade guide.

| Stable in 1.0 | Where it is described |
| --- | --- |
| Workflow format v1 | [workflow-format.md](workflow-format.md), [schema/workflow-v1.schema.json](../schema/workflow-v1.schema.json) |
| Bundle format v1 (`.grt`) | [bundles.md](bundles.md) |
| Plugin manifest v1 (`protocol_version: 1`) | [plugin-manifest.md](plugin-manifest.md) |
| CLI: `graphrt run`, `serve`, `validate`, `bundle` | [cli.md](cli.md) |
| HTTP API of `graphrt serve` under `/v1/runs` | [serving.md](serving.md) |

A preview surface works and is tested, but its options, files and HTTP shapes
may change in a minor release. Each change is listed in the changelog. Pages of
preview surfaces start with **Status: preview**.

| Preview in 1.0 | Where it is described |
| --- | --- |
| `graphrt gateway` | [gateway.md](gateway.md), [gateway-protocol.md](gateway-protocol.md) |
| Gateway HA | [gateway-ha.md](gateway-ha.md) |
| Cloud providers of the gateway and `graphrt deploy` (Kubernetes, Cloud Run, ECS Fargate, Lambda, Fly, Azure Container Apps) | [deploy.md](deploy.md), [gateway-cloud-run.md](gateway-cloud-run.md), [gateway-aws.md](gateway-aws.md), [gateway-fly.md](gateway-fly.md), [kubernetes-provider.md](kubernetes-provider.md), [deploy-azure.md](deploy-azure.md) |
| Direct deploys (`graphrt deploy --direct` to Fly, Cloud Run, Lambda) | [deploy-direct.md](deploy-direct.md), [deploy-cloud-run.md](deploy-cloud-run.md), [deploy-direct-aws.md](deploy-direct-aws.md) |
| Skills | [skills.md](skills.md) |
| Learning | [learning.md](learning.md) |

What a surface not listed here guarantees is described on its own page. Until
1.0.0 is released, every surface may still change in a minor release.

## Supported versions

Which releases get fixes is in [SECURITY.md](../SECURITY.md#supported-versions):
from 1.0, the latest 1.x minor release, and security fixes for the minor
release before it.
