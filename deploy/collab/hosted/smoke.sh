#!/usr/bin/env bash
# Smoke test of a deployed collaboration server: two clients co-edit a project, an outsider is
# refused, the free plan's quotas hold (crates/graphrt-collab/tests/live_smoke.rs). It makes
# accounts and workspaces, and deletes the workspaces at the end.
#
#   deploy/collab/hosted/smoke.sh https://collab.graphrt.com
#
# The invites come from the server itself, which the script reaches one of two ways:
#   DEPLOY_HOST=root@collab.graphrt.com      ssh, `docker compose exec` in /opt/graphrt-collab (the hosted server)
#   COLLAB_CONTAINER=name                    a local container that runs `graphrt collab serve`
#                                            (config at COLLAB_CONFIG, default /cfg/collab.yaml)
set -euo pipefail

url="${1:?usage: smoke.sh URL}"
config="${COLLAB_CONFIG:-/etc/graphrt/collab.yaml}"

invite() { # WORKSPACE NAME -> the code of an owner invite
  local name="$1"
  if [[ -n "${DEPLOY_HOST:-}" ]]; then
    ssh "$DEPLOY_HOST" "cd /opt/graphrt-collab && docker compose exec -T collab graphrt collab invite --config '$config' --workspace '$name' --role owner --hours 2"
  elif [[ -n "${COLLAB_CONTAINER:-}" ]]; then
    docker exec "$COLLAB_CONTAINER" graphrt collab invite --config "$config" --workspace "$name" --role owner --hours 2
  else
    echo "set DEPLOY_HOST or COLLAB_CONTAINER" >&2
    return 1
  fi | sed -n 's/^code:[[:space:]]*//p'
}

owner="$(invite 'Smoke team')"
outsider="$(invite 'Outsider team')"
[[ -n "$owner" && -n "$outsider" ]] || { echo "no invite code from the server" >&2; exit 1; }

# The codes are secrets for two hours: they stay in this process, not in the log.
GRAPHRT_COLLAB_LIVE_URL="$url" GRAPHRT_COLLAB_LIVE_OWNER="$owner" GRAPHRT_COLLAB_LIVE_OUTSIDER="$outsider" \
  cargo test -p graphrt-collab --features server,client --test live_smoke -- --nocapture
