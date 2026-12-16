#!/usr/bin/env bash
# Checks scripts/release-tag.sh against throwaway git repositories (no network).
#   scripts/test-release-tag.sh
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
script="$root/scripts/release-tag.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT INT TERM

fail() { echo "FAIL: $*" >&2; exit 1; }
expect() { # <name> <expected action> <expected commit subject>
  out="$("$script" "$work/repo")"
  action="$(sed -n 's/^action=//p' <<<"$out")"
  commit="$(sed -n 's/^commit=//p' <<<"$out")"
  [[ "$action" == "$2" ]] || fail "$1: action '$action', want '$2' ($out)"
  subject="$(git -C "$work/repo" log -1 --format=%s "$commit")"
  [[ "$subject" == "$3" ]] || fail "$1: commit '$subject', want '$3'"
  echo "ok: $1"
}

bash -n "$script"
if command -v shellcheck > /dev/null 2>&1; then shellcheck "$script" "$0"; fi

git init -q -b main "$work/repo"
cd "$work/repo"
git config user.email test@example.com
git config user.name test
cargo() { printf '[workspace]\nmembers = []\n\n[workspace.package]\nversion = "%s"\nedition = "2024"\n\n[workspace.dependencies]\nx = { version = "%s" }\n' "$1" "$2" > Cargo.toml; }
changelog() { printf '# Changelog\n\n## [Unreleased]\n\n%s' "$1" > CHANGELOG.md; }

cargo 1.0.0 1.0.0; changelog $'## [1.0.0] - 2026-01-01\n'
git add -A; git commit -qm "chore(release): 1.0.0 (#1)"
git tag v1.0.0
expect "tagged version" skip "chore(release): 1.0.0 (#1)"

echo "x" > other.txt; git add -A; git commit -qm "feat: something (#2)"
cargo 1.0.0 1.0.1; git add -A; git commit -qm "build(deps): touch Cargo.toml, same version (#3)"
expect "Cargo.toml change without a bump" skip "chore(release): 1.0.0 (#1)"

cargo 1.1.0 1.1.0; changelog $'## [1.1.0] - 2026-02-01\n\n## [1.0.0] - 2026-01-01\n'
git add -A; git commit -qm "chore(release): 1.1.0 (#4)"
expect "release commit" create "chore(release): 1.1.0 (#4)"

echo "y" >> other.txt; git add -A; git commit -qm "docs: after the release (#5)"
expect "release commit below HEAD (retry)" create "chore(release): 1.1.0 (#4)"
git tag v1.1.0
expect "retry after the tag exists" skip "chore(release): 1.1.0 (#4)"

cargo 1.2.0 1.2.0; changelog $'## [1.2.0] - 2026-03-01\n\n## [1.1.0] - 2026-02-01\n'
git add -A; git commit -qm "fix: bump the version by accident (#6)"
expect "bump outside a release PR" skip "fix: bump the version by accident (#6)"

cargo 1.3.0 1.3.0; git add -A; git commit -qm "chore(release): 1.3.0 (#7)"
expect "no CHANGELOG section" skip "chore(release): 1.3.0 (#7)"

# A release candidate is tagged like a release, and so is the release after it.
cargo 2.0.0-rc.0 2.0.0-rc.0; changelog $'## [2.0.0-rc.0] - 2026-04-01\n\n## [1.1.0] - 2026-02-01\n'
git add -A; git commit -qm "chore(release): 2.0.0-rc.0 (#8)"
expect "release candidate" create "chore(release): 2.0.0-rc.0 (#8)"
[[ "$("$script" "$work/repo" | sed -n 's/^tag=//p')" == "v2.0.0-rc.0" ]] || fail "release candidate: wrong tag"
git tag v2.0.0-rc.0
cargo 2.0.0 2.0.0; changelog $'## [2.0.0] - 2026-04-08\n\n## [2.0.0-rc.0] - 2026-04-01\n'
git add -A; git commit -qm "chore(release): 2.0.0 (#9)"
expect "release after its candidate" create "chore(release): 2.0.0 (#9)"

echo "all release-tag checks passed"
