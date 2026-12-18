# Contributing

Thanks for helping improve graphrt.

## Setup

Install a stable Rust toolchain (MSRV 1.89 for every crate). Then:

```sh
cargo test --workspace
```

## Before you push

Run the local check before every push. It is required:

```sh
scripts/check.sh
```

It runs the same three commands as the `fmt + clippy + test` job of CI, with
warnings as errors:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features
cargo test --workspace --all-features
```

A failure found by CI costs a full run, and in the merge queue it also holds up
the pull requests behind yours. The script builds into `target/check`, so it does not rebuild what
`cargo build` and `cargo test` keep in `target/debug`.

To run every CI job at once (the three above plus MSRV, core without default
features, wasm32 and the min-size build) against your committed `HEAD`:

```sh
scripts/ci-local.sh            # --skip <job> to leave one out, e.g. --skip size
```

A pull request is tested on Linux and Windows. The macOS jobs (`test (macOS)`
and the iOS sample app) run on `main`, every night and on a pull request with
the `macos` label: ask for the label when your change touches code that is
specific to Apple systems.

Live tests against real model APIs are opt-in and skipped by default. To run
them, set `GRAPHRT_LIVE_PROVIDERS=1` and the provider's key (see
[docs/providers.md](docs/providers.md#live-provider-tests)). The runtime's own
live tests (budgets, context, memory, subagents, the examples) run on AWS Bedrock:

```sh
GRAPHRT_LIVE_PROVIDERS=1 ANTHROPIC_API_KEY=... \
  cargo test -p graphrt-llm --features gemini,bedrock --test live_providers -- --nocapture anthropic::
GRAPHRT_LIVE_PROVIDERS=1 AWS_ACCESS_KEY_ID=... AWS_SECRET_ACCESS_KEY=... \
  cargo test -p graphrt-llm --features gemini,bedrock --test live_budget -- --nocapture
```

## Provider conformance tests

The gateway's cloud providers (Kubernetes, Cloud Run, Container Apps, ECS,
Lambda, Fly) run the shared C1–C13 conformance suite of
`graphrt-provider-api` plus provider-specific checks on every PR, against
local fake servers that model each cloud API. They need no cloud account.
Passing them does not verify a provider on the real platform: a cloud
target counts as verified only after a run on a real account (Cloud Run, ECS
Fargate, Lambda and Fly on 2026-12-12, Container Apps not yet), and each
provider page under `docs/` lists what that still needs. The commands, the
fake servers and the per-case results are in
[crates/graphrt-provider-api/CONFORMANCE.md](crates/graphrt-provider-api/CONFORMANCE.md).

Keep claims about the fakes out of `docs/` and the README: those pages are
published on the project site. It labels a cloud target as measured only when
the provider page records a run on a real account.

## Code guidelines

- No `unwrap()`, `expect()`, `panic!()` or unchecked indexing outside tests
  (enforced by clippy). Return typed errors instead.
- Prefer explicit, readable code over clever one-liners.
- Add tests for every behavior change; node behavior is tested by calling
  `Node::run` with `NodeContext::for_test`, scheduling behavior through the engine.
- Keep `graphrt-core` free of runtime, network and C dependencies so it stays
  portable (including wasm32).
- Document public items.

## Commits

Use [Conventional Commits](https://www.conventionalcommits.org/):
`feat(core): ...`, `fix(http): ...`, `docs: ...`, `refactor(llm): ...`.

## Reporting security issues

Please report vulnerabilities privately through GitHub security advisories
rather than public issues.

## Dependency and license policy

```sh
cargo deny check          # advisories, licenses (deny.toml), duplicate versions, sources
```

New dependencies must use a license in the `deny.toml` allow-list. Keep
`graphrt-core` dependencies minimal.

## Changelog

A pull request with a user-visible change adds a fragment to `changelog.d/`
(`<slug>.<kind>.md`, kind one of `added`, `changed`, `deprecated`, `removed`,
`fixed`, `security`; Markdown bullets) instead of editing `CHANGELOG.md`, so
pull requests in parallel do not conflict. See `changelog.d/README.md`;
`scripts/changelog.py check` validates them.

## Releasing (maintainers)

1. Run `scripts/changelog.py release X.Y.Z`: it moves `Unreleased` and the
   fragments in `changelog.d/` into a new version section of `CHANGELOG.md`
   and deletes the fragments. Then bump `version` in the root `Cargo.toml`
   `[workspace.package]` and `[workspace.dependencies]`.
   The section becomes the GitHub Release body, so start it with a short summary
   paragraph (2 to 4 sentences: what is new and why it matters), then `### Added` /
   `### Changed` / `### Fixed` / `### Security` with short bullets. Check how it
   renders with `scripts/release-notes.sh vX.Y.Z`. The install block it appends
   lives in `.github/release-notes/install.md`.
2. `scripts/publish.sh` — dry run: verifies `graphrt-core` against crates.io and
   packages every other crate.
3. `scripts/test-install.sh` — checks `install.sh` against a fake local release.
4. Open the PR `chore(release): X.Y.Z` with the changelog and the version bump. When it
   merges, `.github/workflows/release-tag.yml` tags the commit `vX.Y.Z` and dispatches
   the release workflow; nobody tags by hand. It tags only when the version has no tag
   yet, `CHANGELOG.md` has its section and the commit is a `chore(release): X.Y.Z`
   commit (`scripts/release-tag.sh`, tested by `scripts/test-release-tag.sh`); otherwise
   it says why in the run summary. Retry with `gh workflow run release-tag.yml`.
   Pushing a tag by hand still starts the release, as a fallback. The release workflow runs the test suite on
   Linux and Windows (`.github/workflows/cross-platform.yml`) and on macOS (its own `test-macos` job), builds
   binaries for Linux (static musl, x86_64 and aarch64), macOS (x86_64 and
   aarch64) and Windows (x86_64 MSVC, static C runtime), runs each binary that
   the runner can execute (`scripts/smoke-release-binary.sh`), publishes the GitHub Release
   "Graphrt X.Y.Z" (body from `scripts/release-notes.sh`) with `SHA256SUMS`, pushes `ghcr.io/<owner>/graphrt`, and publishes crates when the
   repository variable `PUBLISH_CRATES=true` and secret `CARGO_REGISTRY_TOKEN` are set.
   It publishes the npm package `@graphrt-dev/graphrt` with the same version when the
   repository variable `PUBLISH_NPM=true` is set, with trusted publishing or the
   secret `NPM_TOKEN` (a granular npm token that expires: renew it in time, see
   `web/README.md`, Publishing). When the npm job fails, publish the tag again
   with `gh workflow run npm-publish.yml -f tag=vX.Y.Z`. Publishing by hand is
   only the fallback. Once the GitHub Release is out it commits the new
   `Formula/graphrt.rb` to the Homebrew tap Graphrt/homebrew-graphrt
   (`.github/workflows/homebrew-tap.yml`, `packaging/homebrew/update-tap.sh`)
   as a GitHub App. Missing app secrets or a tap failure leave the release
   green and show as a warning in the run summary. Publish the formula again
   with `gh workflow run homebrew-tap.yml -f tag=vX.Y.Z`. Setting up the app
   once: an owner creates a GitHub App in the Graphrt org (no webhook,
   repository permission Contents read and write, nothing else), installs it
   only on Graphrt/homebrew-graphrt, generates a private key and stores the
   App ID and the key in the secrets of Graphrt/graphrt:
   `gh secret set HOMEBREW_TAP_APP_ID -R Graphrt/graphrt` and
   `gh secret set HOMEBREW_TAP_APP_PRIVATE_KEY -R Graphrt/graphrt < key.pem`.
   Last, it deploys the new `-collab` image to https://collab.graphrt.com
   (`.github/workflows/collab-deploy.yml`, see `deploy/collab/hosted/README.md`).
5. macOS runners do not hold the release. The GitHub Release (Linux, Windows,
   Android), the images, crates and npm go out once the Linux and Windows jobs
   pass, with a "macOS follows" note in the release notes. The macOS jobs (tests,
   the darwin archives, the Swift package) run next to them, and `macos-assets`
   adds their files to the same release, writes `SHA256SUMS` again and removes
   the note. The Homebrew tap is updated after that. When the macOS jobs never
   get a runner ("not acquired by Runner", the pool is short of capacity), rerun
   them later with `gh run rerun <run id> --failed`, or run the release again for
   the same tag on Intel:
   `gh workflow run release.yml -f tag=vX.Y.Z -f macos_runner=macos-15-intel`.
   The aarch64 macOS binary is then cross compiled and not smoke tested.
   Consumers that need the darwin archives (the Homebrew tap, the Desktop CLI
   pin) wait for them instead of failing.
6. A release candidate is the same PR with a version like `1.0.0-rc.0`
   (`scripts/changelog.py release 1.0.0-rc.0`, PR `chore(release): 1.0.0-rc.0`,
   tag `v1.0.0-rc.0`). The release workflow runs every job, and what differs
   follows from the `-` in the tag: the GitHub Release is a pre-release and not
   "Latest" (so `install.sh` without `--version` keeps installing the last full
   release), the images get their version tag only (`1.0.0-rc.0`,
   `1.0.0-rc.0-gateway`, ...), npm publishes with the dist-tag `next`, the
   Homebrew tap stays as it is, and the release notes use
   `.github/release-notes/install-prerelease.md`. crates.io and Maven Central
   get the candidate too, and a version there can be yanked but never removed.
   `cargo install` picks a candidate only when its version is named.
   collab.graphrt.com is deployed with the candidate's `-collab` image and
   smoke tested like a release. Put it back with
   `gh workflow run collab-deploy.yml -f version=<last release>` when the
   candidate should not stay there.

### The plugin SDKs

`graphrt-plugin` for TypeScript (`sdk/typescript`, npm) and for Python (`sdk/python`, PyPI) has its
own number and its own release, apart from the runtime. A pull request that sets the same new version
in `sdk/typescript/package.json` and `sdk/python/pyproject.toml` is the release: when it merges,
`.github/workflows/sdk-publish.yml` runs the tests of both SDKs and publishes the version to npm and
PyPI. It tags nothing and starts no runtime release. A version that is on a registry already is left
alone, and `gh workflow run sdk-publish.yml --ref main` publishes again after a failure.

Settings an owner makes once:

- **GitHub:** the environments `sdk-npm` and `sdk-pypi` in Graphrt/graphrt (Settings, Environments), with
  a required reviewer if you want a pause before each publish.
- **PyPI** (project `graphrt-plugin`, Manage, Publishing, add a GitHub trusted publisher): owner `Graphrt`,
  repository `graphrt`, workflow `sdk-publish.yml`, environment `sdk-pypi`. No token is stored.
- **npm** (package `graphrt-plugin`, Settings, Trusted publisher, GitHub Actions): organization or user
  `Graphrt`, repository `graphrt`, workflow `sdk-publish.yml`, environment `sdk-npm`. npm refuses the OIDC
  exchange of this repository for now (npm/cli#9969, see `.github/workflows/npm-publish.yml`), so also
  keep a fallback: a granular npm token limited to the package `graphrt-plugin` with write access, stored
  as the secret `NPM_SDK_TOKEN` of the environment `sdk-npm` (`gh secret set NPM_SDK_TOKEN --env sdk-npm
  -R Graphrt/graphrt`). The token expires, so renew it in time.
