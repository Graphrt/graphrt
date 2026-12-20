#!/usr/bin/env bash
# Runs on the host (/opt/graphrt-collab/rollback.sh): put back the config, compose
# file, Caddy site and image that ran before the last deploy.sh swap, kept in
# /opt/graphrt-collab/rollback/. Does nothing (exit 0, says so) when there is no
# such swap, e.g. when deploy.sh stopped at the config check.
set -euo pipefail
remote=/opt/graphrt-collab
cd "$remote"
if [[ ! -d rollback ]]; then
  echo "no deploy to roll back (rollback/ is missing): the running server was not changed"
  exit 0
fi
for file in collab.yaml compose.yaml compose.awslogs.yaml .env; do
  if [[ -f "rollback/$file" ]]; then cp -p "rollback/$file" "$file"; fi
done
if [[ -f rollback/graphrt-collab.caddy ]]; then
  cp -p rollback/graphrt-collab.caddy /opt/edge/sites/graphrt-collab.caddy
fi
docker compose up -d --remove-orphans
docker compose -f /opt/edge/compose.yaml --project-directory /opt/edge exec -T caddy caddy reload --config /etc/caddy/Caddyfile
rm -rf rollback
echo "rolled back to $(sed -n 's/^IMAGE=//p' .env) with the config that ran with it"
