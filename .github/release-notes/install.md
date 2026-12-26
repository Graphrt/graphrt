### Install

```sh
# agent build (run, serve, eval, skill, learn)
curl -fsSL https://github.com/{{REPO}}/releases/download/{{TAG}}/install.sh | sh
# gateway build (the same CLI plus `graphrt gateway` and `graphrt deploy`, every provider)
curl -fsSL https://github.com/{{REPO}}/releases/download/{{TAG}}/install.sh | sh -s -- --gateway
brew install {{OWNER}}/graphrt/graphrt
cargo install graphrt-cli                          # add --features gateway-all for the gateway
docker pull ghcr.io/{{OWNER}}/graphrt:{{VERSION}}
```

- **Assets**: `graphrt-<target>` is the agent build. `graphrt-gateway-<target>` (features `gateway-all,eval,online-eval,skills,learning`, with mimalloc) is the gateway build for Linux (static musl, x86_64 and aarch64), macOS (x86_64 and aarch64) and Windows (x86_64 MSVC, see `docs/windows-gateway.md`).
- **Gateway providers**: Cloud Run, ECS Fargate, Lambda and Fly were tested on real accounts, and Kubernetes on a local kind cluster. Azure Container Apps is a preview and has not run on a real account yet.
- **Windows (experimental)**: built, tested and smoke tested on Windows in the release workflow.
