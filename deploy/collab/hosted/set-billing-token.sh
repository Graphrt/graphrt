#!/usr/bin/env bash
# Set billing's service token for closures (`billing.token_env` in collab-hosted.yaml) on the
# hosted server and restart it. The token is read from the terminal without echo, goes to the
# server on stdin, and never appears in a file here, a log or a command line. Run it again with
# a new value to rotate the token; the old one is billing's to revoke.
#
# The server ignores the variable until its config has a `billing` section, and refuses to start
# with that section and no token.
#
# Usage: DEPLOY_HOST=root@<server> deploy/collab/hosted/set-billing-token.sh
set -euo pipefail

: "${DEPLOY_HOST:?Set DEPLOY_HOST, e.g. root@203.0.113.10}"
variable=GRAPHRT_COLLAB_BILLING_TOKEN
read -r -s -p "billing token with the closures scope: " token
echo
# These characters need no quoting in an env file.
[[ "$token" =~ ^[A-Za-z0-9._~+/=-]{24,}$ ]] || { echo "the token needs at least 24 characters of A-Z a-z 0-9 . _ ~ + / = -" >&2; exit 2; }

remote_script=$(cat <<REMOTE
set -euo pipefail
read -r token
cd /opt/graphrt-collab
umask 077
grep -v '^${variable}=' collab.env > collab.env.new || true
printf '%s\n' "${variable}=\$token" >> collab.env.new
mv collab.env.new collab.env
docker compose up -d --force-recreate collab
sleep 3
docker compose logs --tail 3 collab
REMOTE
)
printf '%s\n' "$token" | ssh "$DEPLOY_HOST" "bash -c $(printf '%q' "$remote_script")"
