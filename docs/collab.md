# Collaboration server

`graphrt collab` lets a team build agents together in Graphrt Desktop. Everyone
in a workspace opens the same agent and sees who else is there. Their edits to
the graph, the prompts and the layout show up as they happen. Edits made offline
merge when the laptop is back online. Graphrt runs a hosted server, and a
company can run the same server on its own machines.

Single player use does not change: without a server, Graphrt Desktop works
offline with no account, as before.

How it works inside: [design/collab.md](design/collab.md).

## Contents

- [Quick start (local)](#quick-start-local)
- [Hosted or self hosted](#hosted-or-self-hosted)
- [Config](#config)
- [Sign in](#sign-in)
- [Roles](#roles)
- [Deploy](#deploy): container, compose with HTTPS, Kubernetes (Helm), TLS without a proxy
- [Plugin services](#plugin-services)
- [Security](#security)
- [API](#api)
- [Closing accounts and teams](#closing-accounts-and-teams): disable, enable and delete accounts, and what billing is told
- [Operations](#operations): backups, logs, limits, upgrades

## Quick start (local)

> **Where the command comes from.** `graphrt collab` is not in the release
> binaries (the archives on GitHub Releases, `install.sh`, npm and Homebrew).
> There `graphrt collab key` fails with `unrecognized subcommand 'collab'` and
> `graphrt --help` does not list it. Get it in one of two ways:
>
> - The image `ghcr.io/graphrt/graphrt:<version>-collab` (tag `collab` for the
>   latest). Its entrypoint is `graphrt`, so
>   `docker run --rm ghcr.io/graphrt/graphrt:collab collab key` runs `graphrt collab key`.
> - A build from source with the cargo feature `collab`:
>   `cargo install graphrt-cli --features collab`, or
>   `cargo install graphrt-cli --no-default-features --features collab` for
>   the server alone, the build the image uses.
>
> The commands below assume a `graphrt` that has it.

```sh
cat > collab.yaml <<'EOF'
public_url: http://127.0.0.1:8790
data_dir: ./collab-data
EOF
graphrt collab invite --config collab.yaml --workspace "My team"   # prints a link
graphrt collab serve --config collab.yaml
```

In Graphrt Desktop: **Settings > Team server**, enter `http://127.0.0.1:8790`,
**Check connection**, then **Share > Join a team** and paste the link. The
link works once and makes you the owner of "My team". Share an agent, invite
others from the Share dialog.

Plain `http://` works for `localhost` only. A server other people use needs
HTTPS (see [Deploy](#deploy)).

## Hosted or self hosted

One binary, one image, `mode` in the config:

| | `hosted` | `self_hosted` (default) |
| --- | --- | --- |
| For | Graphrt's service, many teams | one company on its own server |
| Who signs in | anyone the identity provider signs in, narrowed by `auth.roles` when set | only who `auth.roles` lets in (domains, groups, owners) |
| Who creates workspaces | any account, up to `limits.workspaces_per_account` | people the roles make `operator` or `owner`, and owners of a workspace |
| Quotas | per plan (`limits`) | defaults suit a team |

Workspaces are isolated from each other in both modes: separate directories,
membership checked on every request, access tokens scoped to one workspace.

## Config

```yaml
mode: self_hosted                       # or hosted
public_url: https://collab.example.com  # what people enter in Desktop, https:// unless loopback
listen: 0.0.0.0:8790                    # default 127.0.0.1:8790
data_dir: /var/lib/graphrt-collab
tls: { cert: /etc/graphrt/tls.crt, key: /etc/graphrt/tls.key }   # or a TLS proxy in front
behind_proxy: false                     # true: client address from X-Forwarded-For (rate limits)
allowed_origins: []                     # web pages that may open sync sessions, besides public_url

auth:
  oidc:                                 # optional: the company's identity provider
    issuer: https://login.microsoftonline.com/<tenant>/v2.0
    client_id: 00000000-0000-0000-0000-000000000000
    client_secret_env: GRAPHRT_COLLAB_OIDC_SECRET
    groups_claim: groups
  providers: []                         # or several providers, each a sign in button (below)
  roles:                                # the console's role rules
    owners: [it-admin@example.com]
    groups: { graphrt-builders: operator }
    allowed_domains: [example.com]
    default_role: viewer
  invite_accounts: false                # invite codes make accounts (default: on without a provider)
  access_token_minutes: 10
  refresh_token_days: 30
  signing_key_env: GRAPHRT_COLLAB_SIGNING_KEY
  web_clients: []                       # web apps that sign people in here, e.g. Graphrt Studio (below)

limits:
  workspaces_per_account: 5             # hosted
  projects_per_workspace: 200
  members_per_workspace: 100
  max_doc_bytes: 8388608                # one project, encoded
  max_message_bytes: 1048576            # one sync message
  sessions_per_account: 20
  messages_per_second: 60               # per sync session
  requests_per_minute: 300              # per account, or per address signed out
  auto_versions: 100
  version_every_minutes: 10
  by_workspace:                         # other quotas for some workspaces (a bigger plan)
    ws_0123456789abcdef: { projects_per_workspace: 200, members_per_workspace: 100 }

audit: { retention_days: 365 }
secrets: { key_env: GRAPHRT_COLLAB_SECRETS_KEY }   # or key_file
plugins: { dirs: [/plugins], trusted: [collab-webhooks] }
admin: { clients: [] }                  # preview: the operator's admin API, off unless a client is listed (below)
```

`oidc`, `roles`, `audit` and `secrets` are the blocks of the
[admin console](console.md), with the same meaning. Unknown keys are errors.
Check a config with `graphrt collab check --config collab.yaml`.

Keys, from the environment (never in the config file):

| Variable | What | Without it |
| --- | --- | --- |
| `GRAPHRT_COLLAB_SIGNING_KEY` | signs access tokens (32 bytes, hex or base64) | a key generated in `data_dir/signing.key` |
| `GRAPHRT_COLLAB_SECRETS_KEY` | encrypts workspace secrets (AES-256-GCM) | secrets cannot be set |
| `oidc.client_secret_env` | the identity provider's client secret | a public client (PKCE only) |
| `providers[].client_id_env` | a provider's client id | that provider is off (the server starts without it and says so) |
| `providers[].client_secret_env` | a provider's client secret | the server does not start while the client id is set |

`graphrt collab key` prints a new random key (see
[Quick start](#quick-start-local) for where the command comes from).

## Sign in

**With the identity provider.** Register the server as a web application at
the provider, with the redirect URI `<public_url>/v1/auth/callback`. Desktop
opens the browser, the person signs in at the provider, and the browser goes
back to Desktop on a loopback address (`http://127.0.0.1:<port>/callback`, as
native apps do). Desktop never sees the password.

**With several providers.** `auth.providers` lists them, and Desktop shows
one button each (e.g. "Sign in with Google" and one for the company's own
provider). All of
them use the same redirect URI. An account is the provider's issuer plus the
person's subject, so the same person at two providers has two accounts.

```yaml
auth:
  providers:
    - id: google                        # a to z, 0 to 9, -: what the app sends
      name: Google                      # the button (default: from the issuer)
      issuer: https://accounts.google.com
      client_id_env: GRAPHRT_COLLAB_GOOGLE_CLIENT_ID
      client_secret_env: GRAPHRT_COLLAB_GOOGLE_CLIENT_SECRET
      auth_params: { prompt: select_account }
    - id: acme                          # the company's own provider (Keycloak, Okta, Entra ID, ...)
      name: Acme
      issuer: https://sso.acme.example/realms/staff
      client_id_env: GRAPHRT_COLLAB_ACME_CLIENT_ID
      client_secret_env: GRAPHRT_COLLAB_ACME_CLIENT_SECRET
```

Each entry also takes `client_id` (instead of `client_id_env`), `scopes`
(default `openid email profile`), `groups_claim` and `auth_params`, as `oidc`
does. A provider whose `client_id_env` is empty is off until it is set, so a
server can go live before every provider is registered. `GET /v1/info` lists
the providers that are on, and `GET /v1/auth/login?provider=<id>` picks one
(the first without it).

An issuer is one address: each ID token must name exactly the issuer of the
discovery document (for Entra ID, the issuer of the company's tenant,
`https://login.microsoftonline.com/<tenant>/v2.0`). An email is used unless
the token says `email_verified: false`. For a provider that does not say
`email_verified`, `email_verified_claim: <claim>` keeps an email only when
that claim is `true`. Without a verified email the person still signs in, but
invites sent to an email address and `allowed_domains` do not match them.

**From a web app.** A web app such as Graphrt Studio signs people in through
the server too: it sends the browser to `GET /v1/auth/login` with its own
`redirect_uri`, and its server trades the code. Such an app is a
confidential client registered in the config:

```yaml
auth:
  web_clients:
    - id: acme-studio                   # a to z, 0 to 9, -: the app's client_id
      redirect_uris: [https://acme.studio.graphrt.com/auth/callback]
      secret_sha256: <the 64 hex digits of the secret's SHA-256>
      return_urls: [https://acme.studio.graphrt.com/]   # optional, for the invite page
```

- `redirect_uris` match exactly (no patterns): `https://`, or `http://` to a
  loopback host for development. Every other address is refused, as before.
- The client secret stays with the app (its server's environment). The
  config holds its SHA-256: `printf %s "$SECRET" | sha256sum`. Make the
  secret with `graphrt collab key`.
- The app still sends a PKCE challenge (S256), and may send `client_id`
  (the redirect URI must then be one of that client's) and `device_name`
  (the name of the sign in in `/v1/me`).
- The provider sends the browser back to `<public_url>/v1/auth/callback` as
  for Desktop, so nothing changes at the provider. The server then sends it
  to the app's redirect URI with `code` (one use, 60 seconds) and `state`.
- The app's server trades the code with `POST /v1/auth/token`:
  `{"grant_type": "authorization_code", "code", "code_verifier", "redirect_uri", "client_id", "client_secret"}`.
  Without the client's id and secret the code is refused (and used up). The
  answer, refresh and sign out are the same as for Desktop. In Rust:
  `Api::login_url` and `Api::exchange_web_code` of the `client` feature.

One server can register the web apps of many teams (a hosted server), each
with its own secret, so the secret of one cannot take the codes of another.

### A web app that manages workspaces

An app that makes a workspace for each of its teams (Graphrt Studio's hosted
signup) must also remove it when the team is removed there, when no owner is
signed in. A workspace says which web client may do that:

- An owner puts the workspace under a client with
  `PUT /v1/workspaces/{ws}/manager` and `{"client_id", "client_secret"}`. The
  app sends this with the owner's access token right after it made the
  workspace. The secret proves the app asked for it, so nobody can hand a
  workspace to another app. `managed_by` in the workspace's details names the
  client. `DELETE /v1/workspaces/{ws}/manager` takes it back.
- The app deletes it with `DELETE /v1/managed/workspaces/{ws}` and
  `Authorization: Basic <client id>:<client secret>` (base64, RFC 7617). The
  answers: 200 deleted, 404 no such workspace (already gone), 403 a workspace
  that is not under this client, 401 wrong credentials. The delete is in the
  server's audit log with the client as the actor.
- Workspaces an app made before the server kept this are named in the config:

  ```yaml
  auth:
    web_clients:
      - id: acme-studio
        # ...
        adopted_workspaces: [ws_0123456789abcdef01234567]
  ```

A client deletes only these two kinds. The secret of a client never deletes a
workspace of another client or one that people made by themselves, and wrong
credentials count against the sign in attempts of the address.

**With invite codes only.** Without a provider (or with `invite_accounts: true`),
an invite link alone makes an account with the name the person types. This
fits small teams and guests. The first owner of a new server joins with:

```sh
graphrt collab invite --config collab.yaml --workspace "Acme" [--role owner] [--email a@x.com] [--hours 72]
```

It works next to a running server. The link is `<public_url>/join#<code>`:
the code is after `#`, so it never reaches a server log.

**Joining in the browser.** The invite page itself can join, without Desktop.
It shows the workspace, the role and the invited email, and a button for each
identity provider. The person signs in, and the page redeems the invite with
`POST /v1/invites/redeem` exactly as Desktop does, then signs the browser out
again (`POST /v1/auth/logout`): the page keeps no sign in, the app signs in
on its own. The code stays in the fragment and in the tab's session storage
while the person signs in, and leaves the browser only in the bodies of the
preview and redeem requests. An invite for an email address needs a sign in
with that address, and an invite works once.

- The page signs in like an app on a loopback address: its redirect URI is
  `<public_url>/join` exactly, with PKCE and no client secret. Nothing else
  needs registering, also not at the provider.
- To send people back to a web app afterwards, link to
  `<public_url>/join?return_to=<url>#<code>`. `<url>` must be one of the
  `return_urls` of a web client in `auth.web_clients`, matched exactly
  (`https://`, or `http://` to a loopback host). Any other `return_to` gets a
  400 page, so the page is no open redirect.
- On a server without an identity provider the page tells how to join with
  Desktop (the invite makes an account there, `invite_accounts`).
- In `mode: hosted` the page ends with links to Graphrt's privacy policy and
  terms, in English and Indonesian. A self hosted server's page has none. The
  page sends no referrer, so its address never reaches graphrt.com.

Sessions: a sign in lasts `refresh_token_days` without use. Access tokens last
`access_token_minutes` and are renewed by the app. A refresh token rotates on
every use, and one used twice (copied) ends that sign in.

## Roles

The console's three roles, in each workspace:

| Role | In Desktop | May |
| --- | --- | --- |
| `viewer` | Can view | open shared agents read only, see who is there, see versions |
| `operator` | Can edit | edit, share new agents, save and restore versions |
| `owner` | Owner | invite and remove people, change roles, services, secrets, the audit log, delete |

Role changes and removals apply at once, to open sessions too. A workspace
keeps at least one owner.

## Deploy

The image `ghcr.io/graphrt/graphrt:<version>-collab` (tag `collab` for the
latest) holds only the collaboration server: about 9 MB, about 4 MiB of
memory when idle. Run it with `collab serve --config ...`. It is the only
prebuilt way to get `graphrt collab` (see [Quick start](#quick-start-local)).
The `graphrt` of the other images and of the release archives has no `collab`
command.

### Compose with automatic HTTPS

`deploy/collab/` has `compose.yaml` (the server and Caddy, which gets a
Let's Encrypt certificate), `Caddyfile` and `collab.yaml`:

```sh
cd deploy/collab
# set the DNS name in Caddyfile and public_url in collab.yaml
echo "GRAPHRT_COLLAB_SIGNING_KEY=$(docker run --rm ghcr.io/graphrt/graphrt:collab collab key)" > .env
echo "GRAPHRT_COLLAB_SECRETS_KEY=$(docker run --rm ghcr.io/graphrt/graphrt:collab collab key)" >> .env
docker compose up -d
docker compose exec collab graphrt collab invite --config /etc/graphrt/collab.yaml --workspace "My team"
```

### Kubernetes (Helm)

```sh
# `graphrt collab key` needs a build with the collab feature, the image has it
kubectl create secret generic graphrt-collab-keys \
  --from-literal=GRAPHRT_COLLAB_SIGNING_KEY=$(docker run --rm ghcr.io/graphrt/graphrt:collab collab key) \
  --from-literal=GRAPHRT_COLLAB_SECRETS_KEY=$(docker run --rm ghcr.io/graphrt/graphrt:collab collab key)
helm install collab deploy/collab/helm/graphrt-collab \
  --set config.public_url=https://collab.example.com --set ingress.host=collab.example.com
```

One replica with a persistent volume (a project's live room lives in one
process). The ingress keeps WebSockets open for an hour, the app reconnects
on its own after that.

### TLS without a proxy

```yaml
tls: { cert: /etc/graphrt/tls.crt, key: /etc/graphrt/tls.key }
```

PEM files, rustls with TLS 1.2 and 1.3. A certificate from a company CA works
when the CA is trusted by the computers running Desktop (Desktop uses the
system's trust store).

### Hosted service

`deploy/collab/collab-hosted.yaml` is the config of Graphrt's hosted server
at `https://collab.graphrt.com`: `mode: hosted`, open sign up with Google,
invite codes for people without it, and the free plan's quotas:

| Limit | Free plan | Self hosted default |
| --- | --- | --- |
| `workspaces_per_account` | 2 | 5 |
| `projects_per_workspace` | 10 | 200 |
| `members_per_workspace` | 5 | 100 |
| `max_doc_bytes` (one project) | 2 MiB | 8 MiB |
| `max_message_bytes` | 512 KiB | 1 MiB |
| `sessions_per_account` | 5 | 20 |
| `messages_per_second` (per session) | 30 | 60 |
| `requests_per_minute` | 120 | 300 |
| `auto_versions` (per project) | 30 | 100 |

They are config, so a plan change is a config change and a restart.
`limits.by_workspace` gives one workspace other `projects_per_workspace` and
`members_per_workspace` (a team on a bigger plan), by its id (`ws_...`, in
`GET /v1/workspaces`). A
person over a quota gets an error that names the limit.

`deploy/collab/hosted/` has the setup of the hosted server (Docker Compose
on an AWS Lightsail host behind Caddy), its deploy script, daily backups with a
restore script, and a smoke test of the live server that every release runs.

## Plugin services

Plugins can run server side services for the workspaces that enable them,
for example sending changes to a team chat, a shared knowledge index, or
tool credentials kept as workspace secrets. A plugin declares them in its
manifest (`services`, see [plugin-manifest.md](plugin-manifest.md#services)).

```yaml
plugins:
  dirs: [/plugins]               # installed plugins (graphrt plugin install --dir /plugins ...)
  trusted: [collab-webhooks]     # plugins that may receive the secrets workspaces grant
```

- A service is off until an owner enables it for a workspace:
  `PUT /v1/workspaces/{ws}/services/{plugin}/{service}` with
  `{"enabled": true, "secrets": ["WEBHOOK_URL"]}`. Secrets are set first with
  `PUT /v1/workspaces/{ws}/secrets/{name}` (owners, values never shown again).
- Events: `project.changed` (a few seconds after editing stops),
  `version.saved`, `member.joined`. Project content goes along only to
  services that declare `reads_projects`.
- Calls: `POST /v1/workspaces/{ws}/services/{plugin}/{service}/call` by members
  with the service's `access` role.
- The plugin runs like any graphrt plugin: its own process with a scrubbed
  environment (or an HTTP service), timeouts and size limits. Every grant,
  event and call is in the workspace's audit log.

The `collab-webhooks` plugin of the
[plugin catalog](https://github.com/Graphrt/graphrt-plugins) posts events to
a webhook (Slack, Microsoft Teams, any HTTPS endpoint) with an HMAC signature.

## Security

- **TLS** on the server or a proxy. A non loopback `http://` public URL stops
  the server at startup, Desktop refuses plain http except localhost.
- **Tokens**: access tokens last 10 minutes and are scoped to one workspace
  for sync. Refresh tokens rotate, are kept hashed, and a copied one ends its
  sign in.
- **Authorization** on every request and every sync message: non members get
  404, members without the role 403 (audited as `denied`), viewers' edits are
  refused.
- **Input**: every update is size checked, decoded and applied before anyone
  else sees it. A bad one is refused and the project reloads from disk.
  Presence is rewritten with the identity the server verified.
- **Rate limits** per sync session, per account, per address and on sign in.
- **Audit log** per workspace (the console's, hash chained):
  `GET /v1/workspaces/{ws}/audit` for owners.
- **At rest**: files only the server's user can read. Put `data_dir` on an
  encrypted volume. Workspace secrets are encrypted with the secrets key.

## API

All under `<public_url>`. JSON bodies, `Authorization: Bearer <access token>`
except the first group.

**Stable from 1.0:** every route below but the invite page, the browser sign in
with an identity provider (`/join`, `/join.js`, `/v1/auth/login`,
`/v1/auth/callback`), the plugin services (`.../services*`) and the operator's
admin API (`/v1/admin/*`, below), which stay preview. The stable routes are in the OpenAPI file
[schemas/collab-v1.openapi.json](schemas/collab-v1.openapi.json), with their
bodies, status codes and the error object, and a test calls every one on a real
server and checks each answer against it (`crates/graphrt-collab/tests/openapi.rs`).
A release only adds to them: a new route, an optional field, a new value.
Clients ignore fields they do not know. What is stable is the API and the sync
protocol. The `graphrt collab` command and the keys of `collab.yaml` are still
preview.

| Route | Who | What |
| --- | --- | --- |
| `GET /healthz`, `GET /readyz` | anyone | probes |
| `GET /v1/info` | anyone | server, version, mode, sign in methods (what Desktop's "Check connection" reads) |
| `GET /join` | anyone | the page an invite link opens: joins in the browser (`return_to` optional, registered) |
| `GET /join.js` | anyone | the script of that page |
| `GET /v1/auth/login` | apps | start a sign in (`redirect_uri` loopback or of a web client, `state`, `code_challenge` S256, optional `provider`, `client_id`, `device_name`) |
| `POST /v1/auth/token` | apps | `authorization_code` (code, code_verifier, redirect_uri, and `client_id`, `client_secret` for a web client) or `refresh_token` |
| `POST /v1/auth/logout` | apps | end a sign in (`refresh_token`) |
| `POST /v1/invites/preview` | anyone | what an invite is for |
| `POST /v1/invites/redeem` | anyone | join (signed in, or a new account where allowed) |
| `POST /v1/auth/scoped` | signed in | an access token for one workspace |
| `GET /v1/me` | signed in | the account, its workspaces, its sign ins |
| `GET, POST /v1/workspaces` | signed in | list, create |
| `GET, PATCH, DELETE /v1/workspaces/{ws}` | viewer, owner, owner | details, rename, delete |
| `GET /v1/workspaces/{ws}/members`, `PUT, DELETE .../members/{account}` | viewer, owner | members, role, remove (anyone may leave) |
| `PUT, DELETE /v1/workspaces/{ws}/manager` | owner | puts the workspace under a web client (`client_id`, `client_secret`), takes it back |
| `DELETE /v1/managed/workspaces/{ws}` | the web client that manages it (`Authorization: Basic`) | deletes the workspace with no person signed in |
| `GET, POST /v1/workspaces/{ws}/invites`, `DELETE .../invites/{id}` | owner | invites |
| `GET, POST /v1/workspaces/{ws}/projects` | viewer, operator | list, create (with first `content`) |
| `GET, PATCH, DELETE /v1/workspaces/{ws}/projects/{p}` | viewer, operator, owner | content and who is online, rename, delete |
| `GET .../projects/{p}/sync` | viewer | the sync WebSocket (workspace scoped token) |
| `GET, POST .../projects/{p}/versions`, `GET .../versions/{n}`, `POST .../versions/{n}/restore` | viewer, operator | versions |
| `GET /v1/workspaces/{ws}/audit` | owner | the audit log (filters of the console's audit API) |
| `GET /v1/workspaces/{ws}/secrets`, `PUT, DELETE .../secrets/{name}` | owner | workspace secrets (names only) |
| `GET /v1/workspaces/{ws}/services`, `PUT .../services/{plugin}/{service}`, `POST .../call` | viewer, owner, per service | plugin services |

### The operator's admin API (preview)

For the people who **run** a hosted server, not for a team's owner: lists of every account and
every workspace for an internal dashboard and, for a client with `access: close`, disabling,
enabling and deleting accounts ([Closing accounts and teams](#closing-accounts-and-teams)). It is
**off by default**. On a server
whose config lists no admin client these routes do not exist (`404`, the same answer as any
unknown route). It is **preview**: not part of the stable routes, not in the OpenAPI file, and
it may change between releases.

```yaml
admin:
  clients:
    - id: hq                            # what the service sends as x-admin-client
      key_env: GRAPHRT_COLLAB_ADMIN_HQ_KEY    # the variable that holds its key, never the key itself
    - id: ops
      key_env: GRAPHRT_COLLAB_ADMIN_OPS_KEY
      access: close                     # may also disable, enable and delete accounts
```

The key (at least 32 characters) comes from the environment. A listed client whose variable is
empty or too short stops the server from starting, so the API is never half configured. `access`
is `read` unless it says `close`: a client of a dashboard keeps reading only, and a separate key
closes accounts.

| Route | What |
| --- | --- |
| `GET /v1/admin/stats` | counts: accounts (all, disabled, new and active in 7 and 30 days), workspaces, members, projects |
| `GET /v1/admin/accounts?cursor=&limit=` | a page of accounts in id order: id, kind, email, name, created, last seen, disabled, number of workspaces |
| `GET /v1/admin/workspaces?cursor=&limit=` | a page of workspaces: id, name, created, owners, counts of members and projects, `managed_by` |
| `GET /v1/admin/workspaces/{ws}` | one workspace with its members and their roles |
| `GET /v1/admin/accounts/{id}` | one account: its workspaces and roles, its number of sign ins, its closures |
| `GET /v1/admin/closures?state=` | what billing was told and what still waits (`pending`, `done`, `failed`, `cancelled`, `superseded`) |
| `POST /v1/admin/accounts/{id}/disable`, `.../enable`, `.../delete` | change an account (`access: close`, a dry run with any client) |
| `POST /v1/admin/closures` | close an owner at billing from here: a team, or an owner removed before (`access: close`, a dry run with any client) |
| `POST /v1/admin/closures/retry` | send waiting closures now, `{"id": "clo_..."}` for one, also a failed one (`access: close`) |

Lists answer `{ "items": [...], "next_cursor": "<id>" | null }`; `limit` is 1 to 200 (default 50).
No answer holds a token, a refresh record, an invite code, a secret or the identity provider's
subject. Only the `POST` routes change anything, and only for a client with `access: close`
(another client gets `403`, written to the audit log as `denied`).

There is no bearer token. Every request is **signed** with the client's key (HMAC SHA-256) and
says when it was signed and for whom:

```text
x-admin-client:     ops
x-admin-timestamp:  <seconds since 1970>       refused when more than 5 minutes off
x-admin-actor:      <email of the person the service acts for>
x-admin-request-id: <the caller's id of this request>
x-admin-reason:     <why, optional; percent encoded UTF-8>
x-admin-signature:  hex(HMAC-SHA256(key, message))

message = "v1\n" timestamp "\n" METHOD "\n" path-and-query "\n" actor "\n" request-id "\n"
          reason "\n" hex(SHA-256(body))
```

A vector to check a client against: key `an-admin-key-of-at-least-32-characters-0001`, timestamp
`1797500000`, `GET /v1/admin/accounts?limit=2`, actor `ops@operator.example`, request id `req-1`,
reason `weekly review`, empty body: signature
`ab88a2a5449470ca37cfe4a35628978033048f70a81babc0daaeafcbceaaff6b`.

The path is the one the client sends (with the path prefix of `public_url`, if any). The body
of the `GET` routes is empty, and the signature covers the body of the `POST` routes as sent. The actor, the request id and the reason are inside the signature (the
reason as it is sent, percent encoded; the audit log keeps it decoded), so what the audit log says
is what the client signed. A wrong signature, an unknown client and a
stale timestamp get the same `401`; a missing header is `400`. Refusals count against the
address like failed sign ins (`429` past the limit); accepted requests do not. Every call is
written to the server's audit log (`admin.stats`, `admin.accounts.list`, `admin.accounts.get`,
`admin.accounts.disable`, `admin.accounts.enable`, `admin.accounts.delete`, `admin.closures.list`,
`admin.closures.create`, `admin.closures.retry`, `admin.workspaces.list`, `admin.workspaces.get`, with the actor kind `admin`, the client id, the email it acted for, the
request id and the reason), and every refusal as `admin.auth`, `denied`.

Errors are `{"error": {"code", "message"}}` with codes `unauthorized`,
`forbidden`, `not_found`, `bad_request`, `conflict`, `rate_limited`, `limit`
(`403` over a quota), `internal` and `service_failed`. Every error is that JSON:
also an unknown route (`404`), a wrong method (`405`) and a body or query the
server cannot read (`400`, a body over 256 KiB too).

The sync protocol is the Yjs sync protocol (y-protocols) over a binary
WebSocket with subprotocol `graphrt-collab.v1`, plus Graphrt control messages
(Yjs custom message 100). Browsers pass the token as the subprotocol
`bearer.<token>`. A Rust app uses the `client` feature of `graphrt-collab`
(`Api`, `LiveProject`, `LoopbackLogin`).

Both sides ping an open sync session every 30 seconds, so a proxy in front
(Cloudflare, a load balancer) does not close a quiet one. A session that
hears nothing for 90 seconds (not even the answer to a ping) is closed: the
server frees it, the app reconnects and merges.

**Inside another server.** An app with its own axum server can serve the
collaboration server next to its routes, in one process and on one port:
`server::http::router(&server)` merged into the app's router (a path in
`public_url`, e.g. `https://studio.example.com/collab`, becomes the prefix of
every route), `server::http::start_housekeeping(&server)` once at start, and
`Server::shutdown()` when the app stops. Serve the app with
`into_make_service_with_connect_info::<SocketAddr>()` so rate limits see the
client address.

## Closing accounts and teams

An operator turns off or deletes an account on a running server, with no file to edit and no
restart, through the admin API (a client with `access: close`) or `graphrt collab admin`, which
signs the same requests. On a server with `billing` (the hosted one), billing hears of it too:
the account's or the team's Graphrt API keys stop working and its stored provider keys are
deleted.

### Disable, enable, delete

```sh
export GRAPHRT_COLLAB_ADMIN_URL=https://collab.example.com GRAPHRT_COLLAB_ADMIN_CLIENT=ops
export GRAPHRT_COLLAB_ADMIN_ACTOR=you@example.com GRAPHRT_COLLAB_ADMIN_KEY=...   # the key, from your secret store
graphrt collab admin account acct_0123456789abcdef01234567
graphrt collab admin accounts --limit 200
graphrt collab admin disable acct_0123456789abcdef01234567 --dry-run
graphrt collab admin disable acct_0123456789abcdef01234567 --confirm ana@example.com --reason "abuse report 42"
graphrt collab admin enable  acct_0123456789abcdef01234567 --confirm ana@example.com --reason "cleared"
graphrt collab admin delete  acct_0123456789abcdef01234567 --confirm ana@example.com --reason "asked to be deleted"
graphrt collab admin close --kind team --owner ws_0123456789abcdef01234567 --action disable --confirm Acme --reason "owner disabled"
graphrt collab admin closures --state pending
graphrt collab admin retry --reason "billing is back"
graphrt collab admin retry --id clo_0123456789abcdef01234567 --reason "the edge is fixed"
```

The routes take `{"confirm": "<email or name>", "dry_run": false}` and the reason in
`x-admin-reason` (needed except for a dry run). `confirm` must be the account's email (any case)
or its name, so a mistyped account id changes nobody. A dry run changes nothing and answers what
would happen (`would`), and whether `confirm` matches.

| Action | What happens at once |
| --- | --- |
| `disable` | Every sign in (refresh token) of the account ends. Its access tokens are refused on the next request, also by `GET /v1/me`, which billing asks to check a token or a proof. A refresh answers `401`, so an app (Graphrt Studio too) ends its sign in. Its open sync sessions close (WebSocket close code 4000, `this account was disabled`). Signing in again is refused, also through Google or another identity provider (the app gets `access_denied`, `this account is disabled`). The open invites it made are refused while it is disabled. Billing is told (`disable`). |
| `enable` | The account may sign in again. No old sign in comes back. Its invites work again. A disable billing has not answered yet is cancelled. A disable billing answered stays: see below. Refused (`409`) while a delete of the account was answered by billing or may have reached it (billing deletes for good): finish the delete instead. A delete that surely never left is cancelled. |
| `delete` | The account is disabled first, then it leaves every workspace, the open invites it made are revoked, and its file is removed. Refused (`409`) while it is the only owner of a workspace: the error and the dry run name those workspaces. Make someone else an owner there, or close the team and delete its workspace first. When it stops half way (a disk error), the account stays disabled and a second delete finishes it. The same person signing in later gets a new account with a new id. Billing is told (`delete`). |

A second identical call changes nothing and sends nothing again (`"changed": false`). A disable
of an account that is disabled already sends a closure only when billing has none that waits or
was answered for this disable (one answered before an enable and a later disable does not
count): an account disabled before billing was configured, or whose last closure failed or was
cancelled, is closed at billing that way.

**Accounts made by an invite.** Such an account has no identity provider: its refresh token is
its only way in. After a disable and an enable it cannot sign in again (the person would join
with a new invite as a new account). The dry run says so (`cannot_sign_in_again_after_enable`),
and a disable of such an account needs `"final_for_invite_account": true` (`--final`).

**Teams the person alone owns.** A disable leaves the person's teams open at billing (an account
closure closes the personal side only). The dry run and the answer list them (`only_owner_of`).
Close each with `POST /v1/admin/closures` (below), `disable` keeps the workspace and can be
reopened at billing, or remove the team in Studio.

**What stays of a deleted account.** The audit logs of the server and of each workspace keep the
account id, its email and what it did, for `audit.retention_days` (365 days on the hosted
server), because they are hash chained and cannot be edited. The version history of each project
it edited keeps its display name, and so does `updated_by` of the workspace secrets it set.
Workspaces and projects keep the id of who created them. The closure record keeps the account id
and the reason (90 days, longer while it failed). Backups of `data_dir` keep the account file as
long as backups are kept (14 days of daily backups and 7 days of disk snapshots on the hosted
server). The server's own log has account ids in warnings only (30 days in CloudWatch on the
hosted server). Billing keeps its ledger.

### Teams

A team is a workspace. When a workspace is deleted, by an owner (`DELETE /v1/workspaces/{ws}`)
or by the web client that manages it (`DELETE /v1/managed/workspaces/{ws}`, how Graphrt Studio
removes a team), billing is told (`team`, `delete`, the workspace id) before the workspace goes.
While billing is configured, an account deletes at most 20 workspaces a day (each delete leaves a
closure). A suspended Studio team keeps its workspace here, so billing is not told: suspending is
Studio's own step and does not reach this server.

### Closing an owner at billing from here

`POST /v1/admin/closures` (`access: close`) with
`{"owner_kind": "team" | "account", "owner_id": "...", "action": "disable" | "delete", "confirm": "...", "dry_run": false}`
sends a closure for an owner directly:

- a team that exists here: `confirm` is its name. Only billing closes it (keys and wallet), the
  workspace stays. Use `disable` for a team of a disabled person, so billing can reopen it.
- a team or an account this server no longer has (removed before billing was configured, or
  while an older version ran): `confirm` is the owner id again, and the action `delete`.
- an account that is disabled here, with `disable`: `confirm` is its email or name.

An open account is refused (`409`): use its own disable. So is `delete` of an account this server
still has: use its own delete, which also removes it here. A closure of the same owner and action
that still waits is given back instead of a second one.

### Billing

```yaml
billing:
  url: https://billing.example.com          # unset: no billing (every self hosted server)
  token_env: GRAPHRT_COLLAB_BILLING_TOKEN   # the default, the token itself is in the environment
  timeout_seconds: 10
```

Without `url` nothing is sent and nothing is stored. With `url` and no token the server does
not start (`graphrt collab serve`, `check` and `invite` read the token from `token_env`). The
token is billing's service token with the `closures` scope only.

Each closure is `POST <url>/v1/service/closures` with `Authorization: Bearer <token>`, the
header `idempotency-key: <closure id>` and

```json
{ "owner_kind": "account", "owner_id": "acct_0123456789abcdef01234567", "action": "disable",
  "reason": "abuse report 42", "requested_by": "you@example.com" }
```

`owner_id` is the account id (`acct_...`, the `sub` of this server's access tokens and the
`account.id` of `GET /v1/me`), or the workspace id (`ws_...`, the `id` in `workspaces` of
`GET /v1/me`) for a team: the ids billing keeps for that owner. `requested_by` is the operator's
email, `collab:<account id>` when an owner deleted a workspace, or `collab:client:<id>` when a
web client did. The reason is cut to 256 bytes.

A closure is written to `data_dir/closures/<id>.json` before anything changes, then sent at
once. Before each request it is marked `maybe_reached_billing` on disk. When billing does not
answer, answers `401`, `403`, `429`, `5xx`, an answer without billing's JSON error body (an HTML
page of the edge), or something it cannot read, it stays `pending` and is sent again after 30
seconds, doubling up to an hour, also after a restart (every waiting closure is sent when the
server starts). A `429` (billing's or its edge's limit) ends the pass: the closures left are sent
again after a minute (or the `Retry-After` billing gives), and it does not count as an attempt.
Only a `400` or `409` with billing's own error code (`invalid_request`, `invalid_body`) is final:
the closure is `failed` and waits for the operator, who can send it again with `retry` and its
id. `409 owner_deleted` means billing has the owner deleted for good: a delete closure ends
`done`, a disable `superseded`, both with `billing_deleted: true` and no alarm. Billing is idempotent per owner, so a closure sent
twice changes nothing. A delete that went through here replaces a disable of the same owner that
still waits (`superseded`). Each closure is read again right before its request, so one
cancelled meanwhile is not sent.

The answer of a change shows billing's part (`billing`): `state`, `attempts`,
`maybe_reached_billing`, `last_error`, and when billing answered, `revoked_api_keys`,
`deleted_provider_keys`, `known_owner` (`false`: billing did not know this owner before, most
likely a wrong id, and the answer has a `warning`), each `wallets` entry (frozen, with
`remaining_topup_micro`, the customer's own money left, or null with `needs_manual_review` when
billing cannot tell, and the other fields billing sends, where null means not known, for example
`has_transfers_in` when billing could not read the ledger in time), `untouched_team_keys` (team keys the
person made that stay live: tell that team's owner to replace them) and
`paid_credit_at_most_micro`, the sum of `remaining_topup_micro`, null when one is unknown. It is
**at most** what may have to be given back: pay back only what billing's refund booking answers.
Fields billing adds later are kept and shown as sent. A disable or delete waits a few seconds
for billing (the billing timeout and two seconds) and answers `pending` when billing is slower,
while the request finishes on its own. Every answer of billing is written to the server's audit
log (`billing.closure`) as soon as it comes, also in a pass of `retry` or of the worker that is
cut off later.

**Enabling does not reopen billing.** Billing reopens an owner only with its own operators'
token (`POST /v1/service/closures/reopen`). The note of `enable` says what is known:

- billing answered the disable: it closed the account, ask billing's operators to reopen it.
- the disable was cancelled and no request had left for it (`maybe_reached_billing: false`):
  billing closed nothing.
- the disable was cancelled after a request had left without a sure answer: it is not known,
  check at billing and reopen (which answers `reopened: false` when nothing was closed).
- billing refused it for sure: it closed nothing. No record here: check at billing.
- billing has the owner deleted (`billing_deleted`): it cannot reopen it, the note says so.

Its API keys stay revoked after a reopen: the person makes new ones.

**Watching closures.** `GET /v1/admin/closures` and `GET /v1/admin/stats` have `counts`
(`pending`, `failed`, `stuck`: pending longer than 15 minutes, and the oldest open one). The
server writes one log line with the fixed word `collab_closure_stuck` for each failed or stuck
closure, at most once an hour each, and `collab_closure_paid_credit_left` when billing answered
with paid credit left (or an amount it could not tell). Log shipping can alarm on both.

**What is kept.** Ended team closures 7 days, ended account closures 90 days (the newest of an
account that is still disabled stays), at most 5000 ended closures in all. Pending and failed
ones stay until they end.

## Operations

- **Closures**: `GET /v1/admin/closures?state=pending` (or `graphrt collab admin closures --state
  pending`) lists what still waits for billing. See [Closing accounts and teams](#closing-accounts-and-teams).
- **Backups**: copy `data_dir` (plain files). A copy taken while the server
  runs is consistent per project: `state.bin` is replaced atomically and the
  log is append only.
- **Deleting**: deleting a project or a workspace removes its folder. People who
  have the project open are told to leave, and nothing they still send is
  stored: the folder stays gone, also when the server stops right after. A
  server up to 2.2.0 saved such a project once more about 30 seconds later, which
  left a folder `workspaces/<ws>/projects/<project>/` behind (a deleted
  workspace's then has no `workspace.json`). The server never reads these.
  `graphrt collab cleanup --config collab.yaml --dry-run` lists the folders
  `workspaces/ws_...` that have no `workspace.json` and in which nothing changed
  for a day; without `--dry-run` it removes them, and nothing else. It works next
  to a running server. The folder of a deleted project of a workspace that still
  exists is not removed by it: it is a folder under `projects/` whose id is not
  in the workspace's `workspace.json`, and you can remove it by hand.
- **Logs**: stderr. Sign ins and workspace changes are in `data_dir/audit/`,
  everything of a workspace in `workspaces/<id>/audit/`.
- **Limits**: see [Config](#config). A full project refuses edits with a
  message in Desktop. A slow connection is dropped and resyncs.
- **Upgrades**: stop, replace the binary or image, start. Open sessions are
  told to leave, the apps reconnect and merge. `data_dir/format` holds the
  version of the layout (1). A server up to 0.18 wrote no such file and the next
  release writes it when it opens the directory. A server refuses a directory
  of a newer format (`upgrade graphrt to open it`) and leaves it as it was, so
  keep a copy of `data_dir` before you try a new release. The tests open a
  directory written by the 0.18.0 server and read its accounts, workspaces,
  projects and versions.
- **Scale**: one process serves many workspaces. Running several processes
  needs routing by workspace (one workspace on one process).
