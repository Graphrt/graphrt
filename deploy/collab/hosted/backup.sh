#!/usr/bin/env bash
# data_dir of the hosted collab server to /var/backups/graphrt-collab, kept 14
# days. Installed by deploy.sh as /usr/local/sbin/graphrt-collab-backup and run
# daily at 02:30 UTC by graphrt-collab-backup.timer. The Lightsail instance also
# takes a daily snapshot of the whole disk.
set -euo pipefail
backups=/var/backups/graphrt-collab
install -d -m 0700 "$backups"
stamp="$(date -u +%Y%m%dT%H%M%SZ)"
tar -czf "$backups/collab-$stamp.tar.gz.part" -C /opt/graphrt-collab/data .
mv "$backups/collab-$stamp.tar.gz.part" "$backups/collab-$stamp.tar.gz"
chmod 0600 "$backups/collab-$stamp.tar.gz"
find "$backups" -name 'collab-*.tar.gz' -mtime +14 -delete
ls -l "$backups"
