#!/usr/bin/env bash
# Set the key of an admin client (admin.clients in collab-hosted.yaml) on the
# hosted server and restart it. The key is read from the terminal without echo,
# goes to the server on stdin, and never appears in a file here, a log or a
# command line. Run it again with a new value to rotate the key.
#
# Usage: DEPLOY_HOST=root@<server> deploy/collab/hosted/set-admin-key.sh hq|ops
set -euo pipefail

: "${DEPLOY_HOST:?Set DEPLOY_HOST, e.g. root@203.0.113.10}"
client="${1:?hq or ops}"
case "$client" in
  hq) variable=GRAPHRT_COLLAB_ADMIN_HQ_KEY ;;
  ops) variable=GRAPHRT_COLLAB_ADMIN_OPS_KEY ;;
  *) echo "unknown admin client $client (hq, ops)" >&2; exit 2 ;;
esac
read -r -s -p "key of admin client $client: " key
echo
# The server refuses a key under 32 characters; these characters need no quoting
# in an env file.
[[ "$key" =~ ^[A-Za-z0-9._~-]{32,}$ ]] || { echo "the key needs at least 32 characters of A-Z a-z 0-9 . _ ~ -" >&2; exit 2; }

remote_script=$(cat <<REMOTE
set -euo pipefail
read -r key
cd /opt/graphrt-collab
umask 077
grep -v '^${variable}=' collab.env > collab.env.new || true
printf '%s\n' "${variable}=\$key" >> collab.env.new
mv collab.env.new collab.env
docker compose up -d --force-recreate collab
sleep 3
docker compose logs --tail 3 collab
REMOTE
)
printf '%s\n' "$key" | ssh "$DEPLOY_HOST" "bash -c $(printf '%q' "$remote_script")"
