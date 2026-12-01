#!/usr/bin/env bash
# Restore data_dir of the hosted server from a backup in /var/backups/graphrt-collab
# (graphrt-collab-backup.timer, see backup.sh).
#
# Usage: DEPLOY_HOST=root@<server> deploy/collab/hosted/restore.sh test|apply [backup file name]
#   test   restore into a scratch directory and run `graphrt collab check` on it
#          (the live server is not touched): proves the backup opens.
#   apply  stop the server, replace data_dir with the backup, start it again.
# Without a file name the newest backup is used.
set -euo pipefail

: "${DEPLOY_HOST:?Set DEPLOY_HOST, e.g. root@203.0.113.10}"
mode="${1:?test or apply}"
backup="${2:-}"
[[ "$mode" == test || "$mode" == apply ]] || { echo "mode is test or apply" >&2; exit 2; }
[[ -z "$backup" || "$backup" =~ ^collab-[0-9TZ]+\.tar\.gz$ ]] || { echo "not a backup name: $backup" >&2; exit 2; }

ssh "$DEPLOY_HOST" bash -s -- "$mode" "$backup" <<'REMOTE'
set -euo pipefail
mode="$1"; backup="${2:-}"
backups=/var/backups/graphrt-collab
cd /opt/graphrt-collab
if [[ -z "$backup" ]]; then
  backup="$(ls -1t $backups/collab-*.tar.gz | head -1 | xargs -n1 basename)"
fi
[[ -f "$backups/$backup" ]] || { echo "no backup $backup" >&2; exit 1; }
image="$(sed -n 's/^IMAGE=//p' .env)"
echo "backup: $backup, image: $image"

if [[ "$mode" == test ]]; then
  scratch="$(mktemp -d)"
  trap 'rm -rf "$scratch"' EXIT
  install -d -o 65532 -g 65532 "$scratch/data"
  tar -xzf "$backups/$backup" -C "$scratch/data"
  chown -R 65532:65532 "$scratch/data"
  # The live config, data_dir pointed at the restored copy.
  sed 's#^data_dir: .*#data_dir: /restored#; s#^listen: .*#listen: 127.0.0.1:18790#' collab.yaml > "$scratch/collab.yaml"
  docker run --rm --network none --user 65532:65532 --env-file collab.env \
    -v "$scratch/data:/restored" -v "$scratch/collab.yaml:/etc/graphrt/collab.yaml:ro" \
    "$image" collab check --config /etc/graphrt/collab.yaml
  echo "restore test ok"
  exit 0
fi

# A backup of the current data first, so an apply can be undone with another apply.
/usr/local/sbin/graphrt-collab-backup >/dev/null
docker compose stop collab
find data -mindepth 1 -delete
tar -xzf "$backups/$backup" -C data
chown -R 65532:65532 data
docker compose up -d collab
docker compose logs --tail 5 collab
echo "restored $backup (the data before it is in the newest backup)"
REMOTE
