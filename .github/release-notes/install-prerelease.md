### Install

This is a release candidate. `install.sh` without `--version`, `brew install` and `cargo install graphrt-cli` keep installing the last full release, so name the version:

```sh
# agent build (run, serve, eval, skill, learn)
curl -fsSL https://github.com/{{REPO}}/releases/download/{{TAG}}/install.sh | sh -s -- --version {{TAG}}
# gateway build (the same CLI plus `graphrt gateway` and `graphrt deploy`, every provider)
curl -fsSL https://github.com/{{REPO}}/releases/download/{{TAG}}/install.sh | sh -s -- --gateway --version {{TAG}}
cargo install graphrt-cli --version {{VERSION}}    # add --features gateway-all for the gateway
docker pull ghcr.io/{{OWNER}}/graphrt:{{VERSION}}
npm install @graphrt-dev/graphrt@next
```

- **Not moved by a release candidate**: the GitHub "Latest" release, the Homebrew formula, the image tags `latest`, `gateway`, `collab`, `python` and `<major.minor>`, and the npm dist-tag `latest`.
- **Assets**: `graphrt-<target>` is the agent build. `graphrt-gateway-<target>` (features `gateway-all,eval,online-eval,skills,learning`, with mimalloc) is the gateway build for Linux (static musl, x86_64 and aarch64), macOS (x86_64 and aarch64) and Windows (x86_64 MSVC, see `docs/windows-gateway.md`).
- **Plugins**: a release candidate is older than its release, so it refuses a plugin whose `min_graphrt_version` is the release itself (`{{VERSION}}` is older than the version it is a candidate for). See `docs/plugin-manifest.md`.
