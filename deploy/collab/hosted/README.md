# Graphrt hosted team server

`https://collab.graphrt.com` runs `graphrt collab serve` with
[`../collab-hosted.yaml`](../collab-hosted.yaml) in Docker Compose on the shared
AWS Lightsail host (`apps-1`, ap-southeast-1). The host's edge Caddy ends TLS
(Let's Encrypt) and proxies to the server; the host itself is set up from
Graphrt/graphrt-landing-page `deploy/aws/host`. DNS: `collab.graphrt.com` A
record (Cloudflare, DNS only) to the host's static IP.

| Piece | What |
| --- | --- |
| `/opt/graphrt-collab/compose.yaml` ([compose.yaml](compose.yaml)) | one container (one process owns `data_dir`), nonroot 65532, read only root filesystem, 256 MiB memory limit |
| `/opt/graphrt-collab/data` | `data_dir` |
| `/opt/graphrt-collab/collab.env` | the signing and secrets keys (made on the host), the Google client id and secret, mode 0600 |
| `/opt/graphrt-collab/collab.yaml` | `collab-hosted.yaml` |
| `/opt/graphrt-collab/rollback/`, `rollback.sh` ([rollback.sh](rollback.sh)) | the files and image that ran before the last deploy, and the script that puts them back |
| `/opt/edge/sites/graphrt-collab.caddy` ([collab.caddy](collab.caddy)) | TLS, HSTS (two years, subdomains), 1 MB body limit; WebSockets pass through with no timeout |
| `graphrt-collab-backup.timer` ([backup.sh](backup.sh)) | `data_dir` every day at 02:30 UTC to `/var/backups/graphrt-collab`, kept 14 days; Lightsail also snapshots the whole disk daily (7 kept) |

## Deploy

Deploys run in GitHub Actions ([`collab-deploy.yml`](../../../.github/workflows/collab-deploy.yml)):

| Trigger | What |
| --- | --- |
| Every release (job `collab` of `release.yml`, after the images are pushed) | deploys `ghcr.io/graphrt/graphrt:<version>-collab` |
| Collab code changed on `main` ([`collab-main.yml`](../../../.github/workflows/collab-main.yml), path filtered, no release needed) | builds and deploys `ghcr.io/graphrt/graphrt:sha-<short sha>-collab`, which reports the version of `Cargo.toml`. Runs are serialized, the newest commit wins. Rerun it by hand: `gh workflow run collab-main.yml` |
| `gh workflow run collab-deploy.yml -f version=X.Y.Z` | deploys that released version: a redeploy, or a rollback to an earlier one |

Each run backs up `data_dir` first (`systemctl start graphrt-collab-backup`) and
deploys with `deploy.sh`:

1. The new files go to `/opt/graphrt-collab/next/`, and the target image checks
   the new `collab.yaml` there (`graphrt collab check`, the host's `collab.env`,
   no network, a throwaway `data_dir`). A config the image refuses (a field it
   does not know yet, a typo) fails the run with exit status 3 and the live
   server untouched.
2. Only then are the files swapped. What ran before (`collab.yaml`,
   `compose.yaml`, `.env` with the image, the Caddy site) is kept in
   `/opt/graphrt-collab/rollback/`.
3. The host must run the new image, and `/v1/info` must report the new version with the Google provider and HSTS.
   When the server does not get there, `rollback.sh` on the host puts the
   previous image and its config back together, and the run fails.

The deploy files (compose, Caddy, `collab-hosted.yaml`) come from `main` (or the
release tag). A deploy from `main` often keeps the running version (a new web
client, say), so `collab-hosted.yaml` may only use fields that version knows.
The workflow `collab-config.yml` checks every pull request that changes it with
the image of the version live at collab.graphrt.com: add a field of a newer
release once that release runs there. SSH uses a deploy-only key, secret `APPS_HOST_SSH_KEY` of the
environment `collab` (main and `v*` tags only); it is `gha-deploy-graphrt-collab` in
root's `authorized_keys` on the host (rotation: Graphrt/graphrt-landing-page
`deploy/aws/ci/README.md`).

Rollback to the previous release:

```sh
curl -s https://collab.graphrt.com/v1/info | jq -r .version   # what runs now
gh workflow run collab-deploy.yml -R Graphrt/graphrt -f version=<earlier version>
```

A data rollback is separate: `restore.sh apply` (below).

Put back what ran before the last deploy by hand (the image and its config):

```sh
ssh root@collab.graphrt.com /opt/graphrt-collab/rollback.sh
```

By hand (break glass), from an operator machine with SSH access:

```sh
docker build --build-arg FEATURES=collab -t graphrt-collab:$(git rev-parse --short HEAD) .
DEPLOY_HOST=root@collab.graphrt.com deploy/collab/hosted/deploy.sh
# or a released image:
DEPLOY_HOST=root@collab.graphrt.com deploy/collab/hosted/deploy.sh ghcr.io/graphrt/graphrt:<version>-collab
```

The first deploy makes `collab.env` with new keys and empty provider
values. Later deploys keep it. The server starts with invite codes only and
says which provider is off.

## Turn on Google

Register the app (redirect URI `https://collab.graphrt.com/v1/auth/callback`,
see [docs/collab.md](../../../docs/collab.md#sign-in)), then:

```sh
DEPLOY_HOST=root@collab.graphrt.com deploy/collab/hosted/set-provider.sh google
```

It asks for the client id and secret, writes them to `collab.env` and
restarts the server. `curl https://collab.graphrt.com/v1/info` then lists the provider.

## Backups and restore

```sh
# Check that the newest backup opens (the live server is not touched):
DEPLOY_HOST=root@collab.graphrt.com deploy/collab/hosted/restore.sh test
# Replace data_dir with a backup (takes a backup of the current data first):
DEPLOY_HOST=root@collab.graphrt.com deploy/collab/hosted/restore.sh apply collab-20261128T023000Z.tar.gz
# A backup now:
ssh root@collab.graphrt.com systemctl start graphrt-collab-backup
```

The backups hold workspace data and the encrypted workspace secrets. The key
that decrypts them is in `collab.env`, not in the backup: keep a copy of that
file somewhere safe, apart from the backups.

## Smoke test

`crates/graphrt-collab/tests/live_smoke.rs` checks a deployed server end to
end: two clients co-edit a project, an outsider is refused, and the free
plan's quotas hold. It makes accounts and workspaces, so take a backup first
and restore it after (`restore.sh apply`). Without the variables it does
nothing (CI).

```sh
invite() { ssh root@collab.graphrt.com "cd /opt/graphrt-collab && docker compose exec -T collab \
  graphrt collab invite --config /etc/graphrt/collab.yaml --workspace '$1' --role owner --hours 2" | sed -n 's/^code:[[:space:]]*//p'; }
GRAPHRT_COLLAB_LIVE_URL=https://collab.graphrt.com \
GRAPHRT_COLLAB_LIVE_OWNER="$(invite 'Smoke team')" GRAPHRT_COLLAB_LIVE_OUTSIDER="$(invite 'Outsider team')" \
  cargo test -p graphrt-collab --all-features --test live_smoke -- --nocapture
```
