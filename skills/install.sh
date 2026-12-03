#!/bin/sh
# Installs the Graphrt skills for coding agents (skills/graphrt*/SKILL.md).
#
#   curl -fsSL https://raw.githubusercontent.com/Graphrt/graphrt/main/skills/install.sh | sh
#   curl -fsSL .../skills/install.sh | sh -s -- --project .
#   sh skills/install.sh --project ~/code/shop        # from a checkout
#
# Options:
#   --project DIR   install into DIR/.claude/skills and DIR/.agents/skills
#                   (default: ~/.claude/skills and ~/.agents/skills, for every project)
#   --agent NAME    claude (.claude/skills), agents (.agents/skills, read by Codex,
#                   Cursor and other agents) or all (default)
#   --ref REF       git branch or tag to download (default: main)
#   --from DIR      copy from this skills directory instead of downloading
#   --agents-md     also write AGENTS.md into the --project directory, unless one exists
#   --uninstall     remove the Graphrt skills from the target directories
#   -h, --help      show this help
#
# Only the directories named graphrt* are written or removed. Other skills stay.
# Environment: GRAPHRT_REPO (owner/repo, default Graphrt/graphrt).
set -eu

REPO="${GRAPHRT_REPO:-Graphrt/graphrt}"
project=""
agent="all"
ref="main"
from=""
agents_md=0
uninstall=0

say() { printf '%s\n' "graphrt-skills: $*" >&2; }
die() { say "error: $*"; exit 1; }

while [ $# -gt 0 ]; do
    case "$1" in
        --project) [ $# -ge 2 ] || die "--project needs a value"; project="$2"; shift ;;
        --agent) [ $# -ge 2 ] || die "--agent needs a value"; agent="$2"; shift ;;
        --ref) [ $# -ge 2 ] || die "--ref needs a value"; ref="$2"; shift ;;
        --from) [ $# -ge 2 ] || die "--from needs a value"; from="$2"; shift ;;
        --agents-md) agents_md=1 ;;
        --uninstall) uninstall=1 ;;
        -h | --help) sed -n '2,21p' "$0" 2>/dev/null || true; exit 0 ;;
        *) die "unknown option: $1 (see --help)" ;;
    esac
    shift
done

case "$agent" in
    claude | agents | all) ;;
    *) die "--agent must be claude, agents or all" ;;
esac
if [ "$agents_md" -eq 1 ] && [ -z "$project" ]; then
    die "--agents-md needs --project"
fi

if [ -n "$project" ]; then
    [ -d "$project" ] || die "no such directory: $project"
    base="$project"
else
    [ -n "${HOME:-}" ] || die "HOME is not set"
    base="$HOME"
fi

targets=""
if [ "$agent" = "claude" ] || [ "$agent" = "all" ]; then targets="$targets $base/.claude/skills"; fi
if [ "$agent" = "agents" ] || [ "$agent" = "all" ]; then targets="$targets $base/.agents/skills"; fi

if [ "$uninstall" -eq 1 ]; then
    for target in $targets; do
        for skill in "$target"/graphrt "$target"/graphrt-*; do
            [ -d "$skill" ] || continue
            rm -rf "$skill"
            say "removed $skill"
        done
    done
    exit 0
fi

tmp=""
template="" # where the AGENTS.md template can be read after this script ends
cleanup() { if [ -n "$tmp" ]; then rm -rf "$tmp"; fi; }
trap cleanup EXIT INT TERM

if [ -z "$from" ]; then
    here=$(dirname "$0")
    if [ -f "$here/graphrt/SKILL.md" ]; then
        from="$here"
    fi
fi

if [ -z "$from" ]; then
    command -v tar >/dev/null 2>&1 || die "required command not found: tar"
    tmp=$(mktemp -d 2>/dev/null || mktemp -d -t graphrt-skills)
    url="https://codeload.github.com/$REPO/tar.gz/$ref"
    say "downloading $REPO@$ref"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$url" -o "$tmp/source.tar.gz" || die "download failed: $url"
    elif command -v wget >/dev/null 2>&1; then
        wget -q "$url" -O "$tmp/source.tar.gz" || die "download failed: $url"
    else
        die "required command not found: curl or wget"
    fi
    mkdir "$tmp/source"
    tar -xzf "$tmp/source.tar.gz" -C "$tmp/source" || die "cannot unpack the download"
    for dir in "$tmp"/source/*/skills; do
        [ -f "$dir/graphrt/SKILL.md" ] && from="$dir"
    done
    [ -n "$from" ] || die "the download of $ref has no skills/graphrt/SKILL.md"
    # The download is deleted when the script ends, so point at the repository.
    template="https://raw.githubusercontent.com/$REPO/$ref/skills/graphrt/assets/AGENTS.md"
fi
[ -n "$template" ] || template="$from/graphrt/assets/AGENTS.md"

[ -f "$from/graphrt/SKILL.md" ] || die "$from has no graphrt/SKILL.md"

for target in $targets; do
    mkdir -p "$target"
    for skill in "$from"/graphrt "$from"/graphrt-*; do
        [ -f "$skill/SKILL.md" ] || continue
        name=$(basename "$skill")
        rm -rf "${target:?}/$name"
        cp -R "$skill" "$target/$name"
    done
    say "installed into $target"
done

if [ "$agents_md" -eq 1 ]; then
    if [ -e "$project/AGENTS.md" ]; then
        say "kept the existing $project/AGENTS.md (template: $template)"
    else
        cp "$from/graphrt/assets/AGENTS.md" "$project/AGENTS.md"
        say "wrote $project/AGENTS.md"
    fi
fi
