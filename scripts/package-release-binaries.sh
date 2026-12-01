#!/usr/bin/env bash
# Build and package the agent and gateway release binaries of one target.
#
#   scripts/package-release-binaries.sh <target> <zig>    e.g. scripts/package-release-binaries.sh x86_64-unknown-linux-musl true
#
# `zig` true builds with cargo-zigbuild (static musl, C dependencies such as
# QuickJS), false with cargo. Writes dist/graphrt-<target>.tar.gz and
# dist/graphrt-gateway-<target>.tar.gz (.zip on Windows) and, when run in GitHub
# Actions, the `agent` and `gateway` binary paths to $GITHUB_OUTPUT for the smoke
# test. Used by the build jobs of .github/workflows/release.yml.
#
# Environment: BIN (graphrt), PROFILE (min-size), EXTRA_FEATURES (agent build),
# GATEWAY_FEATURES (gateway build), all set by release.yml.
set -euo pipefail

target="${1:?usage: package-release-binaries.sh <target> <zig: true|false>}"
zig="${2:?usage: package-release-binaries.sh <target> <zig: true|false>}"
: "${BIN:?BIN must be set}" "${PROFILE:?PROFILE must be set}"
: "${EXTRA_FEATURES:?EXTRA_FEATURES must be set}" "${GATEWAY_FEATURES:?GATEWAY_FEATURES must be set}"

ext=""
case "$target" in *windows*) ext=".exe" ;; esac
mkdir -p dist
# archive-prefix:features (the agent first, then the gateway build).
specs=("${BIN}:$EXTRA_FEATURES" "${BIN}-gateway:$GATEWAY_FEATURES")
for spec in "${specs[@]}"; do
  prefix=${spec%%:*}
  features=${spec#*:}
  if [ "$zig" = "true" ]; then
    cargo zigbuild -p graphrt-cli --locked --profile "$PROFILE" --features "$features" --target "$target"
  else
    cargo build -p graphrt-cli --locked --profile "$PROFILE" --features "$features" --target "$target"
  fi
  name="${prefix}-${target}"
  mkdir -p "dist/$name"
  cp "target/${target}/${PROFILE}/${BIN}${ext}" "dist/$name/"
  cp LICENSE README.md CHANGELOG.md "dist/$name/"
  (
    cd dist
    case "$target" in
      *windows*) 7z a "$name.zip" "$name" >/dev/null ;;
      *) tar -czf "$name.tar.gz" "$name" ;;
    esac
  )
done
if [ -n "${GITHUB_OUTPUT:-}" ]; then
  echo "agent=dist/${BIN}-${target}/${BIN}${ext}" >> "$GITHUB_OUTPUT"
  echo "gateway=dist/${BIN}-gateway-${target}/${BIN}${ext}" >> "$GITHUB_OUTPUT"
fi
