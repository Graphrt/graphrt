#!/usr/bin/env bash
# Decides whether main holds a version that still needs its release tag. Used by
# .github/workflows/release-tag.yml; tested by scripts/test-release-tag.sh.
#
#   scripts/release-tag.sh [repository directory, default .]
#
# Reads `version` of [workspace.package] in Cargo.toml at HEAD and finds the commit
# that set it (the newest commit touching Cargo.toml whose parent had another
# version). Prints key=value lines for $GITHUB_OUTPUT:
#   tag=vX.Y.Z  commit=<sha of that commit>  action=create|skip  reason=<text>
# action=create only when the tag does not exist yet, the version is in CHANGELOG.md
# and the commit is a `chore(release): ...` commit naming the version (the release PR
# stays the only way to start a release). Needs the full history and the tags.
set -euo pipefail
cd "${1:-.}"

version_at() { # <commit>: the [workspace.package] version of Cargo.toml there, or nothing
  git show "$1:Cargo.toml" 2>/dev/null | awk '
    /^\[/ { in_section = ($0 == "[workspace.package]"); next }
    in_section && $1 == "version" { gsub(/[" ]/, "", $3); print $3; exit }'
}

emit() { printf 'tag=%s\ncommit=%s\naction=%s\nreason=%s\n' "$tag" "$commit" "$1" "$2"; exit 0; }

version="$(version_at HEAD)"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || { echo "no [workspace.package] version in Cargo.toml: '$version'" >&2; exit 1; }
tag="v$version"

commit="$(git rev-list -n 1 HEAD)"
for candidate in $(git rev-list HEAD -- Cargo.toml); do
  if [[ "$(version_at "$candidate^")" != "$version" ]]; then
    commit="$candidate"
    break
  fi
done

if git rev-parse -q --verify "refs/tags/$tag" > /dev/null; then
  emit skip "$tag already exists"
fi
grep -q "^## \[$version\]" CHANGELOG.md || emit skip "CHANGELOG.md has no section for $version"
subject="$(git log -1 --format=%s "$commit")"
if [[ "$subject" != "chore(release): "* ]] || [[ "$subject" != *"$version"* ]]; then
  emit skip "$version was set by '$subject', not by a chore(release): $version commit"
fi
emit create "$version was set by '$subject'"
