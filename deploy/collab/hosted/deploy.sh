#!/usr/bin/env bash
# Ship the collab image and config to the shared app host (AWS Lightsail, Docker
# Compose behind the edge Caddy) and restart the server.
#
# Usage: DEPLOY_HOST=root@<server> deploy/collab/hosted/deploy.sh [image]
#   image: a local docker image (default graphrt-collab:<git short sha>, built with
#   `docker build --build-arg FEATURES=collab -t graphrt-collab:<sha> .`), or a
#   registry image such as ghcr.io/graphrt/graphrt:0.6.4-collab (pulled on the host).
#
# collab.env is made on the host once (signing and secrets keys from openssl,
# empty provider ids and secrets), never leaves it, and is kept on later
# deploys. Fill the provider values with set-provider.sh.
set -euo pipefail

: "${DEPLOY_HOST:?Set DEPLOY_HOST, e.g. root@203.0.113.10}"
SSH_COMMAND="${SSH_COMMAND:-ssh -o ControlMaster=auto -o ControlPath=$HOME/.ssh/cm-%C -o ControlPersist=300 -o ConnectTimeout=30 -o ServerAliveInterval=10}"
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
image="${1:-graphrt-collab:$(git -C "$root" rev-parse --short HEAD)}"
config_hash="$(sha256sum "$root/deploy/collab/collab-hosted.yaml" | cut -c1-16)"
remote=/opt/graphrt-collab

if [[ "$image" != */* ]]; then
  echo "==> Loading $image on $DEPLOY_HOST"
  docker save "$image" | $SSH_COMMAND "$DEPLOY_HOST" "docker load -q"
fi

echo "==> Applying (image $image)"
$SSH_COMMAND "$DEPLOY_HOST" "install -d -m 0755 $remote /opt/edge/sites"
upload() { $SSH_COMMAND "$DEPLOY_HOST" "cat > $2" <"$1"; }
upload "$root/deploy/collab/collab-hosted.yaml" "$remote/collab.yaml"
upload "$here/compose.yaml" "$remote/compose.yaml"
upload "$here/collab.caddy" /opt/edge/sites/graphrt-collab.caddy
upload "$here/backup.sh" /usr/local/sbin/graphrt-collab-backup
upload "$here/graphrt-collab-backup.service" /etc/systemd/system/graphrt-collab-backup.service
upload "$here/graphrt-collab-backup.timer" /etc/systemd/system/graphrt-collab-backup.timer
$SSH_COMMAND "$DEPLOY_HOST" bash -s -- "$remote" "$image" "$config_hash" <<'REMOTE'
set -euo pipefail
remote="$1"; image="$2"; config_hash="$3"
cd "$remote"
if [[ ! -f collab.env ]]; then
  # The keys never reach a command line or a log.
  (umask 077
   printf '%s\n' "GRAPHRT_COLLAB_SIGNING_KEY=$(openssl rand -hex 32)" "GRAPHRT_COLLAB_SECRETS_KEY=$(openssl rand -hex 32)" \
     GRAPHRT_COLLAB_GOOGLE_CLIENT_ID= GRAPHRT_COLLAB_GOOGLE_CLIENT_SECRET= > collab.env)
  echo "created collab.env"
fi
install -d -m 0700 -o 65532 -g 65532 data
chmod 0755 /usr/local/sbin/graphrt-collab-backup
printf 'IMAGE=%s\nCONFIG_HASH=%s\n' "$image" "$config_hash" > .env
[[ "$image" == */* ]] && docker compose pull -q
docker compose up -d --remove-orphans
systemctl daemon-reload
systemctl enable --now graphrt-collab-backup.timer >/dev/null
caddy() { docker compose -f /opt/edge/compose.yaml --project-directory /opt/edge exec -T caddy "$@"; }
caddy caddy reload --config /etc/caddy/Caddyfile
for attempt in $(seq 1 60); do
  caddy wget -qO- http://collab:8790/readyz >/dev/null 2>&1 && break
  [[ "$attempt" == 60 ]] && { docker compose logs --tail 30 collab; echo "collab is not ready" >&2; exit 1; }
  sleep 2
done
docker compose logs --tail 5 collab
docker image prune -f >/dev/null
REMOTE
echo "==> Deployed $image"
