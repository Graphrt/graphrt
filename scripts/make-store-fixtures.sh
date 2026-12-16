#!/usr/bin/env bash
# Writes the on disk stores of a released graphrt with that release's own binaries,
# for the store_upgrade tests (docs/upgrading.md, "Stores and their formats").
#
#   scripts/make-store-fixtures.sh 0.18.0 [OUT_DIR]
#
# OUT_DIR (default ./store-fixtures-VERSION) gets:
#   run-store/   graphrt serve --store: one succeeded run and one run paused at its human input node
#   workflows/   the two workflows of the runs, so the paused run resumes on the same graph
#   gateway.db   graphrt gateway --dev: the same two runs behind the gateway
#   memory/      graphrt memory add: one agent note and one user note
#   learning/    graphrt learn add: one lesson for every run and one for a user
#   skills/      graphrt skill install: one skill without tools
# Needs gh (to download the release), curl, tar and python3.
set -euo pipefail

version="${1:?usage: make-store-fixtures.sh VERSION [OUT_DIR]}"
out="$(realpath -m "${2:-store-fixtures-$version}")"
repo="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
pids=()
cleanup() {
  for pid in "${pids[@]:-}"; do
    [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
  done
  rm -rf "$work"
}
trap cleanup EXIT

target="x86_64-unknown-linux-musl"
fetch() {
  local asset="$1" dir="$work/$2"
  mkdir -p "$dir"
  gh release download "v$version" -R Graphrt/graphrt -p "$asset-$target.tar.gz" -D "$dir"
  tar xzf "$dir/$asset-$target.tar.gz" -C "$dir"
  echo "$dir/$asset-$target/graphrt"
}
graphrt="$(fetch graphrt cli)"
gateway="$(fetch graphrt-gateway gw)"
[ "$("$graphrt" --version)" = "graphrt $version" ] || { echo "unexpected binary: $("$graphrt" --version)" >&2; exit 1; }

rm -rf "$out"
mkdir -p "$out/workflows"
for name in hello approval; do
  git -C "$repo" show "v$version:examples/$name.yaml" > "$out/workflows/$name.yaml"
done

wait_for() { # URL
  if [ -n "$(ss -ltn 2>/dev/null | grep -E ":(18791|18792) ")" ] && ! curl -fs "$1" >/dev/null 2>&1; then
    echo "port in use by another process" >&2; return 1
  fi
  for _ in $(seq 1 50); do curl -fs "$1" >/dev/null 2>&1 && return 0; sleep 0.2; done
  echo "no answer from $1" >&2; return 1
}
post() { # URL BODY
  curl -fs -X POST "$1" -H 'content-type: application/json' -d "$2"; echo
}

# Run store.
(cd "$out" && exec "$graphrt" serve workflows --store run-store --addr 127.0.0.1:18791 >"$work/serve.log" 2>&1) &
pids+=("$!")
wait_for http://127.0.0.1:18791/healthz
post http://127.0.0.1:18791/v1/workflows/hello/runs '{"inputs":{"name":"Ada"}}'
post http://127.0.0.1:18791/v1/workflows/approval/runs '{"inputs":{"amount":1200,"reason":"New laptop"}}'
kill "${pids[-1]}"; wait "${pids[-1]}" 2>/dev/null || true
rm -f "$out/run-store/.lock"

# Gateway store: one gateway per workflow on the same database.
mkdir -p "$work/gw-dev"
cp "$out"/workflows/*.yaml "$work/gw-dev/"
gateway_run() { # WORKFLOW BODY
  (cd "$work/gw-dev" && exec "$gateway" gateway --dev "$1.yaml" --listen 127.0.0.1:18792 >"$work/gw.log" 2>&1) &
  local pid="$!"; pids+=("$pid")
  wait_for http://127.0.0.1:18792/healthz
  post http://127.0.0.1:18792/v1/deployments/dev/runs "$2"
  kill "$pid"; wait "$pid" 2>/dev/null || true
}
gateway_run hello '{"inputs":{"name":"Ada"}}'
gateway_run approval '{"inputs":{"amount":1200,"reason":"New laptop"}}'
# One file: fold the write ahead log back in.
python3 - "$work/gw-dev/.graphrt/gateway-dev.db" "$out/gateway.db" <<'PY'
import shutil, sqlite3, sys
src, dst = sys.argv[1:3]
connection = sqlite3.connect(src)
connection.execute("pragma wal_checkpoint(TRUNCATE)")
connection.execute("pragma journal_mode=DELETE")
connection.close()
shutil.copy(src, dst)
PY

# Memory, lessons, skills.
(cd "$out" \
  && "$graphrt" memory --dir memory add support "The agent answers in Bahasa Indonesia" \
  && "$graphrt" memory --dir memory add support --user user-1 "Prefers short answers" \
  && "$graphrt" learn --dir learning add support "Quote the order number in every reply" --kind procedure \
  && "$graphrt" learn --dir learning add support --user user-1 "Address the user by first name")
mkdir -p "$work/skill/greeter"
cat > "$work/skill/greeter/SKILL.md" <<'SKILL'
---
name: greeter
description: Greets people by name in a friendly way.
metadata:
  version: "1.0.0"
---

# Greeter

Greet the person by name, then ask how you can help.
SKILL
(cd "$work/skill" && "$graphrt" skill --dir "$out/skills" install greeter)
find "$out" -name .lock -delete

echo "written to $out"
find "$out/run-store/runs" -mindepth 1 -maxdepth 1 -printf 'run %f\n'
python3 - "$out/gateway.db" <<'PY'
import sqlite3, sys
for run_id, status in sqlite3.connect(sys.argv[1]).execute("select run_id, status from runs order by created_ms"):
    print("gateway run", run_id, status)
PY
