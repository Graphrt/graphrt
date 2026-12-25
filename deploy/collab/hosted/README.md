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
| `/opt/graphrt-collab/compose.awslogs.yaml` ([compose.awslogs.yaml](compose.awslogs.yaml)) | the server's log to CloudWatch `/apps-host/collab` (30 days), used only on a host with `/etc/apps-host/awslogs.enabled` (see "Logs and alarms") |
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

This takes `collab-hosted.yaml` from `main`. Once the config has fields the earlier version does
not know (`ops`, `billing`), run it from that version's tag instead: see "Roll back with the new
config live" below.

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

## The admin API for Catalyst Labs HQ

`collab-hosted.yaml` lists one admin client, `hq` ([docs/collab.md](../../../docs/collab.md),
"The operator's admin API"): the internal dashboard reads counts and lists of
accounts and workspaces with it, nothing else. The server does not start while
the key of a listed client is missing, so set the key before the deploy that
brings this config:

```sh
DEPLOY_HOST=root@collab.graphrt.com deploy/collab/hosted/set-admin-key.sh hq
```

It asks for the key (at least 32 characters, e.g. from `openssl rand -hex 32`;
the same value Catalyst Labs HQ holds as `modules/collab/key`), writes it to
`collab.env` and restarts the server. Run it again with a new value to rotate
the key; the old one stops working at once.

## Closing accounts and teams (runbook)

The operator disables, enables and deletes accounts on the running server, without editing a
file or restarting it ([docs/collab.md](../../../docs/collab.md#closing-accounts-and-teams)).
With `billing` configured, billing (`https://billing.graphrt.com`) also revokes the account's or
the team's Graphrt API keys and deletes its stored provider keys.

### Set it up (once), in this order

Nothing of this is on today: the hosted config has no `ops` client and no `billing` section, so
the server sends nothing to billing and the `hq` client stays read only.

1. Billing: the edge forwards `POST /v1/service/closures` (graphrt-billing PR 107), the SSM
   parameter `/graphrt/gateway/billing-collab-token` exists **before** the billing release, and
   the release deploys `deploy.sh services` with it (when the parameter came later, run
   `deploy.sh services` again: a restart is not enough). Merging the billing version bump
   deploys to production at once: nothing asks for an approval, so create the parameter first
   and merge when you are ready.
2. This server runs a **release** with closures: the first release whose changelog has
   "graphrt collab: the operator disables, enables and deletes accounts" (2.1.0 and 2.1.1 do not)
   (`curl -s https://collab.graphrt.com/v1/info | jq -r .version`), and the release run of that
   version is **finished**, including its job `Deploy collab.graphrt.com`
   (`gh run list -R Graphrt/graphrt --workflow release.yml -L 3`). That job deploys the
   `collab-hosted.yaml` of the commit the run started on, so a release still running would put
   the config of step 5 back to the old one. A build of `main` alone is not enough: it reports
   the version of the last release, and the config check (`collab-config.yml`) then also tests
   that release's `-collab` image, which refuses the new fields.
3. The keys go to `collab.env` on the host, each read without echo:

   ```sh
   DEPLOY_HOST=root@collab.graphrt.com deploy/collab/hosted/set-admin-key.sh ops
   DEPLOY_HOST=root@collab.graphrt.com deploy/collab/hosted/set-billing-token.sh
   ```

   The `ops` key is a new one (`openssl rand -hex 32`), not HQ's, kept in the operators' secret
   store. The token is billing's collab token (`closures` scope only). Both scripts restart the
   server, which ignores the variables until the config names them.
4. The real path, from the host, before any config change (the token is read from `collab.env`,
   never typed on a command line):

   ```sh
   ssh root@collab.graphrt.com 'cd /opt/graphrt-collab && token=$(sed -n "s/^GRAPHRT_COLLAB_BILLING_TOKEN=//p" collab.env) &&
     curl -4 -s -o /dev/null -w "%{http_code}\n" -X POST https://billing.graphrt.com/v1/service/closures \
       -H "content-type: application/json" -d "{}" &&
     curl -4 -s -w "\n%{http_code}\n" -X POST https://billing.graphrt.com/v1/service/closures \
       -H "content-type: application/json" -H "authorization: Bearer $token" -d "{}"'
   ```

   `-4` because the server reaches billing over IPv4 (billing's address list, when it has one,
   holds the host's IPv4 address).

   Without the token it must answer `401`. With it, `400` with `invalid_body`: the path, the token
   and its scope are good and nothing changed. `404` means the edge does not forward the route,
   `401` with the token means a wrong token or a billing that runs without
   `BILLING_COLLAB_TOKEN`, `403` a token without the `closures` scope: stop and fix billing.
5. A pull request adds to `collab-hosted.yaml`:

   ```yaml
   admin:
     clients:
       - id: hq
         key_env: GRAPHRT_COLLAB_ADMIN_HQ_KEY
       - id: ops
         key_env: GRAPHRT_COLLAB_ADMIN_OPS_KEY
         access: close
   billing:
     url: https://billing.graphrt.com
     token_env: GRAPHRT_COLLAB_BILLING_TOKEN
   ```

   `collab-config.yml` checks it with the image that runs there (its placeholder environment has
   both new variables). Its deploy starts the server with it. A server whose config names a key
   that is not in `collab.env` does not start, and the deploy rolls back. Do not merge it while a
   `release.yml` run is in progress. After its deploy, check that
   `graphrt collab admin closures` answers `"billing_configured": true`, and check it again after
   any release that was still running. A `401` for the ops client, or `false`, means the old
   config is back: run `gh workflow run collab-main.yml -R Graphrt/graphrt`, then close what was
   removed in between as in step 7.
6. Close a test account for real: disable it and see `"state": "done"` in `billing`, then reopen
   it at billing (its ops token) and enable it here. The dry run alone proves nothing: it says
   only that billing is configured.
7. Once, for owners closed before the switch: list the disabled accounts and disable each again
   (a disable of a disabled account without a closure of this disable sends one):

   ```sh
   graphrt collab admin accounts | jq -r '.items[] | select(.disabled) | "\(.id) \(.email // .name)"'
   graphrt collab admin disable <acct_...> --confirm "<email or name>" --reason "closed before the switch" --final
   ```

   (`--final` only matters for an account made by an invite, which is disabled already.) A page
   holds 200 accounts, the next one with `--cursor <next_cursor>`. Take the deleted workspaces and
   accounts from the server's audit log on the host (`workspace.delete` and
   `admin.accounts.delete` in `/opt/graphrt-collab/data/audit/`) and close each:

   ```sh
   graphrt collab admin close --kind team --owner <ws_...> --action delete --confirm <ws_...> --reason "closed before the switch"
   graphrt collab admin close --kind account --owner <acct_...> --action delete --confirm <acct_...> --reason "closed before the switch"
   ```

### Running `graphrt collab admin`

The release binaries (install.sh, npm, Homebrew) have no `collab` command. It is in the
`-collab` image, whose entrypoint is `graphrt`, so on an operator machine with Docker:

```sh
graphrt() {
  docker run --rm -e GRAPHRT_COLLAB_ADMIN_URL -e GRAPHRT_COLLAB_ADMIN_CLIENT -e GRAPHRT_COLLAB_ADMIN_ACTOR \
    -e GRAPHRT_COLLAB_ADMIN_KEY "ghcr.io/graphrt/graphrt:$(curl -s https://collab.graphrt.com/v1/info | jq -r .version)-collab" "$@"
}
```

Every `graphrt collab admin ...` below then runs in that image. It must be a release with
closures (the tag `<version>-collab` of a release older than closures has no `collab admin`). A
build with `cargo install --path crates/graphrt-cli --features collab` works too.

### Close an account

```sh
export GRAPHRT_COLLAB_ADMIN_URL=https://collab.graphrt.com GRAPHRT_COLLAB_ADMIN_CLIENT=ops
export GRAPHRT_COLLAB_ADMIN_ACTOR=<your email>
read -rs GRAPHRT_COLLAB_ADMIN_KEY && export GRAPHRT_COLLAB_ADMIN_KEY   # the ops key
graphrt collab admin account <acct_...>                       # who it is, its teams
graphrt collab admin disable <acct_...> --dry-run             # what would happen
graphrt collab admin disable <acct_...> --confirm <email or name> --reason "<why>"
```

The answer says how many sign ins ended, how many sessions closed, how many of its invites are
refused now, and billing's part: `revoked_api_keys`, `deleted_provider_keys`, `known_owner`, each
wallet, `untouched_team_keys` (team keys the person made that stay live: tell that team's owner)
and `paid_credit_at_most_micro`. That amount is **at most** the customer's money: before paying
anything back, book the refund at billing and pay exactly what that booking answers. A null
amount, or `needs_manual_review` on a wallet, means billing could not tell: review it by hand.
`"state": "pending"` means billing has not answered yet: the server keeps sending it.

An account made by an invite (`kind: invite`) cannot sign in again after an enable. The dry run
says so, and its disable needs `--final`.

**Teams it alone owns** (`only_owner_of` in the answer) stay open at billing. Close each:

```sh
graphrt collab admin close --kind team --owner <ws_...> --action disable --confirm "<team name>" --reason "<why>"
```

`disable` can be reopened at billing. To remove the team for good, remove it in Studio (a team
Studio made), or make yourself an owner on the host:

```sh
ssh root@collab.graphrt.com 'cd /opt/graphrt-collab && docker compose exec -T collab \
  graphrt collab invite --config /etc/graphrt/collab.yaml --workspace "<name>" --role owner'
```

Check that the printed workspace id is the one in the answer, join with the link and delete the
workspace (that sends its own team closure).

To delete an account, the same with `delete`. It is refused while the account is the only owner
of a team, and the error names those teams: close them first as above. What stays after a delete
is in docs/collab.md ("What stays of a deleted account"): audit logs 365 days, display names in
project versions, backups 14 days, disk snapshots 7 days, CloudWatch 30 days.

`enable` lets the person sign in again. It does **not** reopen billing. Read its `note`: when
billing closed the account, or it is not known whether it did, ask billing's operators to reopen
it (`POST /v1/service/closures/reopen`, their ops token, which answers `reopened: false` when
nothing was closed). Only when the note says "billing closed nothing" is there nothing to do.

### Closures waiting for billing

```sh
graphrt collab admin closures --state pending     # waiting, with attempts and the last error
graphrt collab admin closures --state failed      # billing refused (400, 409 with its error code)
graphrt collab admin retry --reason "billing is back"
graphrt collab admin retry --id <clo_...> --reason "fixed"    # also sends a failed one again
```

A pending closure is sent again on its own (30 seconds, doubling to an hour, and at every start).
`counts` in the list and in `GET /v1/admin/stats` show how many wait, failed or are stuck (waiting
over 15 minutes). The server writes `collab_closure_stuck` to its log for each failed or stuck
closure, at most once an hour each, and `collab_closure_paid_credit_left` when billing answered
with paid credit left: both are for an alarm (the metric filters belong in
Graphrt/graphrt-landing-page `deploy/aws/host/logs.yaml`, next to `collab_audit_write_failed`).
A `401` or `403` from billing means the token in `collab.env` is wrong or lacks the `closures`
scope, or billing runs without its copy: fix it, then `retry`. A failed closure of `400
invalid_request` needs a look at the owner id. When it cannot be sent from here, close the owner
by hand with billing's ops token (graphrt-billing docs/owner-closures.md).

### Roll back with the new config live

Once `ops` or `billing` is in `collab-hosted.yaml`, the documented rollback from `main` gives a
release without closures a config it refuses (exit 3, the current version keeps running). Run it
from that release's tag, so its config goes with it (here the release before closures, 2.1.1):

```sh
graphrt collab admin closures --state pending      # note what still waits
gh workflow run collab-deploy.yml -R Graphrt/graphrt --ref v2.1.1 -f version=2.1.1
```

A version without closures ignores `data_dir/closures/`: waiting closures go out when a version
with closures runs again, but teams removed in between leave no closure. After coming back, close those by hand
as in step 7 (their `workspace.delete` entries in the audit log).

## Logs and alarms

The server logs to stderr. On a host set up with Graphrt/graphrt-landing-page
`deploy/aws/host/setup-logs.sh` (the Docker daemon gets credentials that may only
write to the log groups `/apps-host/*`, and the file `/etc/apps-host/awslogs.enabled`
appears), `deploy.sh` adds `compose.awslogs.yaml` (`COMPOSE_FILE` in `.env`) and the
log goes to CloudWatch `/apps-host/collab`, kept 30 days. Without that file the
server keeps the host's local `json-file` log (3 × 10 MB), so a deploy never depends
on CloudWatch. `docker compose logs` works either way.

The stack `apps-host-logs` (graphrt-landing-page `deploy/aws/host/logs.yaml`) alarms
to the SNS topic `graphrt-gateway-alarms` when

- a line holds `collab_audit_write_failed`: the server or a workspace could not
  write its audit log (the event happened, its record is missing),
- more than a few lines start with `warning: collab:` within 5 minutes.

Keep the marker `collab_audit_write_failed` unchanged in the code
(`crates/graphrt-collab/src/server/util.rs`).

## Backups and restore

```sh
# Check that the newest backup opens (the live server is not touched):
DEPLOY_HOST=root@collab.graphrt.com deploy/collab/hosted/restore.sh test
# Replace data_dir with a backup (takes a backup of the current data first):
DEPLOY_HOST=root@collab.graphrt.com deploy/collab/hosted/restore.sh apply collab-20261128T023000Z.tar.gz
# A backup now:
ssh root@collab.graphrt.com systemctl start graphrt-collab-backup
```

After `restore.sh apply` the accounts, workspaces and closures are as in the backup. Compare
them with the backup of the current data that restore.sh took first: an account disabled or
deleted, or a team removed, since the backup is open again here while billing has it closed.
Close those again (disable or delete here, or `graphrt collab admin close`), and look at the
pending closures of the restored data (`closures --state pending`): they are sent when the server
starts.

The backups hold workspace data and the encrypted workspace secrets. The key
that decrypts them is in `collab.env`, not in the backup: keep a copy of that
file somewhere safe, apart from the backups.

## Smoke test

`crates/graphrt-collab/tests/live_smoke.rs` checks a deployed server end to
end: two clients co-edit a project, an outsider is refused, and the free
plan's quotas hold. It makes accounts and workspaces, and deletes the
workspaces again at the end (the accounts stay: deleting one takes the admin API's
`ops` client, which the smoke test does not hold). Without the variables it does nothing (CI).

Every release runs it against https://collab.graphrt.com, right after the deploy
checked `/v1/info` (`smoke: true` of the `collab` job in `release.yml`,
`collab-deploy.yml`). When it fails, the run puts the previous image and its
config back, as it does when `/v1/info` is wrong. `data_dir` was backed up
before the deploy. By hand, with `ssh` access to the host and a Rust toolchain:

```sh
DEPLOY_HOST=root@collab.graphrt.com deploy/collab/hosted/smoke.sh https://collab.graphrt.com
```

`smoke.sh` takes the two invites from the server itself (owner role, two hours)
and keeps them out of the log. Against a local container, set
`COLLAB_CONTAINER=<name>` and `COLLAB_CONFIG=<path of the config in it>` instead.
The quotas it checks are the free plan's: a server with other limits fails the
quota steps on purpose.
