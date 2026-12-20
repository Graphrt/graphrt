#!/usr/bin/env bash
# Ship the collab image and config to the shared app host (AWS Lightsail, Docker
# Compose behind the edge Caddy) and restart the server.
#
# Usage: DEPLOY_HOST=root@<server> deploy/collab/hosted/deploy.sh [image]
#   image: a local docker image (default graphrt-collab:<git short sha>, built with
#   `docker build --build-arg FEATURES=collab -t graphrt-collab:<sha> .`), or a
#   registry image such as ghcr.io/graphrt/graphrt:0.6.4-collab (pulled on the host).
#
# Exit status 3: the image refused the config, nothing changed on the host.
# After a swap, /opt/graphrt-collab/rollback.sh puts the files and the image that
# ran before back (collab-deploy.yml does that when the new server fails its check).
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
# Everything that decides how the server starts goes to next/ first. The target
# image checks the config there (`graphrt collab check`, with the host's
# collab.env and a throwaway data_dir) before anything live changes: a config
# the image refuses (e.g. a field it does not know yet) fails the deploy with
# the running server untouched. Only then are the files swapped, and the
# files and image that ran before are kept in rollback/ for rollback.sh.
$SSH_COMMAND "$DEPLOY_HOST" "install -d -m 0755 $remote /opt/edge/sites && rm -rf $remote/next && install -d -m 0755 $remote/next"
upload() { $SSH_COMMAND "$DEPLOY_HOST" "cat > $2" <"$1"; }
upload "$root/deploy/collab/collab-hosted.yaml" "$remote/next/collab.yaml"
upload "$here/compose.yaml" "$remote/next/compose.yaml"
upload "$here/compose.awslogs.yaml" "$remote/next/compose.awslogs.yaml"
upload "$here/collab.caddy" "$remote/next/graphrt-collab.caddy"
upload "$here/rollback.sh" "$remote/next/rollback.sh"
upload "$here/backup.sh" /usr/local/sbin/graphrt-collab-backup
upload "$here/graphrt-collab-backup.service" /etc/systemd/system/graphrt-collab-backup.service
upload "$here/graphrt-collab-backup.timer" /etc/systemd/system/graphrt-collab-backup.timer
$SSH_COMMAND "$DEPLOY_HOST" bash -s -- "$remote" "$image" "$config_hash" <<'REMOTE'
set -euo pipefail
remote="$1"; image="$2"; config_hash="$3"
cd "$remote"
# The rollback state belongs to one deploy: a refused config below must never
# roll back to what ran before an earlier, successful deploy.
rm -rf rollback
if [[ ! -f collab.env ]]; then
  # The keys never reach a command line or a log.
  (umask 077
   printf '%s\n' "GRAPHRT_COLLAB_SIGNING_KEY=$(openssl rand -hex 32)" "GRAPHRT_COLLAB_SECRETS_KEY=$(openssl rand -hex 32)" \
     GRAPHRT_COLLAB_GOOGLE_CLIENT_ID= GRAPHRT_COLLAB_GOOGLE_CLIENT_SECRET= > collab.env)
  echo "created collab.env"
fi
install -d -m 0700 -o 65532 -g 65532 data
chmod 0755 /usr/local/sbin/graphrt-collab-backup
if [[ "$image" == */* ]]; then docker pull -q "$image" >/dev/null; fi

echo "==> Checking the config with $image"
if ! docker run --rm --network none --env-file collab.env --user 65532:65532 --read-only \
  --tmpfs /data:uid=65532,gid=65532,mode=0700 \
  -v "$remote/next/collab.yaml:/etc/graphrt/collab.yaml:ro" \
  "$image" collab check --config /etc/graphrt/collab.yaml; then
  rm -rf next
  echo "$image refuses the new collab.yaml: nothing was changed, the running server is untouched" >&2
  exit 3
fi

# Keep what runs now, for rollback.sh.
install -d -m 0700 rollback
for file in collab.yaml compose.yaml compose.awslogs.yaml .env; do
  if [[ -f "$file" ]]; then cp -p "$file" "rollback/$file"; fi
done
if [[ -f /opt/edge/sites/graphrt-collab.caddy ]]; then
  cp -p /opt/edge/sites/graphrt-collab.caddy rollback/graphrt-collab.caddy
fi

mv next/collab.yaml collab.yaml
mv next/compose.yaml compose.yaml
mv next/compose.awslogs.yaml compose.awslogs.yaml
mv next/rollback.sh rollback.sh
chmod 0755 rollback.sh
mv next/graphrt-collab.caddy /opt/edge/sites/graphrt-collab.caddy
rmdir next
printf 'IMAGE=%s\nCONFIG_HASH=%s\n' "$image" "$config_hash" > .env
# Ship the logs to CloudWatch only once the host is set up for it (compose.awslogs.yaml).
if [[ -f /etc/apps-host/awslogs.enabled ]]; then
  echo "COMPOSE_FILE=compose.yaml:compose.awslogs.yaml" >> .env
  echo "logs go to CloudWatch /apps-host/collab"
fi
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
