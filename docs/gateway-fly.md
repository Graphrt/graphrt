# Fly Machines provider (`provider-fly`)

> Status: stable ([stability.md](stability.md)). It ran on a real Fly.io organization. `graphrt gateway` uses this provider with
> `--features gateway-fly` (`kind: fly` under `providers:`) and
> `graphrt deploy --target fly` deploys versions. A gateway and a pool on
> real Fly.io ran on 2026-11-28 and again on 2026-12-12: see [Verified on real Fly](#verified-on-real-fly-2026-11-28),
> [again with 0.17.0](#verified-on-real-fly-again-2026-12-12-graphrt-0170),
> [percentiles, retirement and drain](#percentiles-retirement-and-drain-2026-12-12)
> and [Not verified yet on real Fly](#not-verified-yet-on-real-fly).
> See [docs/gateway.md](gateway.md#providers).
> This page describes how the Fly target behaves and how to set it up.

For a single agent served straight by the Fly proxy, without a gateway, see
[direct deploys](deploy-direct.md) (`graphrt deploy --target fly --direct`).

The `graphrt gateway` stays on all the time and wakes agents
(`graphrt serve --trust-gateway`) only when there is work. On Fly, each
deployment version is a **pool of Fly Machines** in one app:

| | |
| --- | --- |
| Crate / feature | `graphrt-provider-fly`, cargo feature `provider-fly` (`deploy` sub-feature for `graphrt deploy`) |
| Addressing | per replica, over Fly's private 6PN network: `http://[fdaa:…]:8080` |
| Scaler | the gateway (0→N, least loaded) |
| Wake | `start` of a pooled Machine: resumes a **suspended** snapshot first (target p95 ≤ 800 ms, measured p50 1.2 s and p95 2.3 s, not met), then a stopped one (cold, target p95 ≤ 2.5 s, measured p95 1.5 s, met) |
| Release | `suspend`; if Fly refuses (guest > 2 GB, swap, unsupported) it falls back to `stop` (cold) and remembers that for the Machine |
| Request / SSE limit | none |
| Grace | `stop_config.timeout` = Fly's `kill_timeout`, set by `graphrt deploy` (default and maximum 300 s) |
| API calls | Machines REST API v1: list, start, suspend, stop, wait, create, destroy, secrets. No Fly SDK |
| Credentials | gateway: one deploy token per app (start/suspend/stop/list); deploy: a token that may create apps and set secrets |

## How it works

```text
graphrt deploy --target fly
  ├─ app exists?  no → POST /v1/apps (needs `org`)
  ├─ secrets      → POST /v1/apps/{app}/secrets   (values from the deploying shell)
  └─ pool         → POST /v1/apps/{app}/machines × pool_size, skip_launch (stopped)
                     metadata graphrt_pool=1, graphrt_deployment, graphrt_version

gateway wake(d, n)                      gateway release(r)
  GET  machines?metadata.…  (1 call)      GET  machines/{id}
  POST machines/{id}/start  (per miss)    POST machines/{id}/suspend  ─refused→ POST …/stop
  GET  machines/{id}/wait?state=started
```

- **Singleflight:** concurrent wakes of one version share one pass, so 20
  simultaneous first requests start one Machine (conformance C1).
- A warm wake (enough Machines already started) costs one `GET`, with no
  mutation. A cold wake costs three calls per Machine.
- **Capacity:** when a host is full (`409 insufficient … available`, or
  `insufficient_capacity`), the provider tries the next pool Machine. When
  the pool is used up, it creates a clone of a pool member (same config, a
  new deterministic name). Fly's placer then picks another host, up to
  `max_machines_per_version`. After that, the error is `Capacity`.
- **Versions** are separate pools, selected by metadata. A suspended pool of
  version N−1 can still be woken while the gateway keeps it (7 days,
  decision 6). `FlyDeployDriver::retire_version` destroys it afterwards.
- **Rate limit:** one token bucket per gateway (20 calls/s, burst 40). Fly
  limits mutations to about 1/s per Machine and action. Retries of 429, 5xx,
  408 and 412 use jittered exponential backoff. On a 401, the token is read
  again once (rotation) and the call is retried.

## Setting it up

1. **Gateway inside the same Fly organization.** 6PN addresses are reachable
   only from the same org (or over a WireGuard peer). Run the gateway as its
   own Fly app, and point it at the internal API:
   `api_base_url = "http://_api.internal:4280"`. Outside Fly, use
   `https://api.machines.dev` plus a WireGuard tunnel for 6PN.
2. **Agents listen on IPv6.** 6PN is IPv6, so the agent's command must bind
   `[::]`, for example `graphrt serve /app/workflows --addr [::]:8080 --trust-gateway`.
   The command is the whole argv, as for the other providers: its program
   becomes the Machine's `init.entrypoint` and the rest its `init.cmd`. A
   command that starts with a graphrt subcommand (`serve ...`, the form shown
   here up to 0.6.3) keeps the image's own entrypoint (`graphrt`).
   The pool has no public `services`: only the gateway can reach it. The
   gateway signs each call (HMAC per deployment). 6PN is shared by the whole
   organization, so it is not a trust boundary by itself.
3. **Tokens.**
   - Gateway (run-time): `fly tokens create deploy -a <app>`, one per app, in
     `FLY_API_TOKEN` or a mounted file. The gateway re-reads it after a 401.
   - Deploy (CLI/CI): a token that can create the app and set secrets.
4. **Secrets** are Fly app secrets. Fly injects them as environment variables
   when a Machine boots. The deployment spec carries references only:
   - `env:LOCAL_VAR`: `graphrt deploy` reads `LOCAL_VAR` from the deploying
     shell and writes it as the Fly secret named like the variable in the
     agent.
   - `fly:NAME`: the secret must already exist (`fly secrets set NAME=…`).
     Fly injects secrets under their own name, so `NAME` must equal the env
     name.

   The gateway never sees a value. The Machine config contains none either.

### Provider settings of a deployment spec

| Key | Default | Meaning |
| --- | --- | --- |
| `app` | deployment name | Fly app holding the pool |
| `org` | – | org slug; needed only to create a missing app |
| `region` | Fly default | region of the pool Machines |
| `network` | org default | custom 6PN network for a new app |
| `cpu_kind` | `shared` | `shared` or `performance` |
| `pool_size` | `max_replicas` | stopped Machines created per version (1–100) |

Resources: `cpu_millis` is rounded up to whole CPUs. `memory_mib` is rounded
up to 256 MB steps (default 256 MB). Keep guests at or below **2 GB** so
suspend works; above that every release is a cold `stop`.

## Drain and `kill_timeout`

- `graphrt deploy` sets `stop_config = {signal: SIGTERM, timeout: "<grace_secs>s"}`.
  `grace_secs` defaults to 300, which is also Fly's maximum.
- Give the agent's drain deadline at most `grace − 2 s` (for example
  `--drain-timeout 298s` with the default). Runs that do not finish in time
  are preempted and continue on another replica (decision 1, at-least-once
  per node).
- `restart.policy = "no"`: a Machine that dies on its own stays stopped. The
  gateway sees it in `list` and re-dispatches its runs (C5).
- Fly's own `init` is PID 1 in a Machine, so SIGTERM reaches `graphrt`
  directly. A plain `fly.toml` deployment without the gateway still uses
  `kill_timeout = 5 s` unless you set it. Raise it there too.
- The gateway suspends a replica only after it has drained (`active_runs = 0`).
  A suspended process is frozen with its memory. On resume, its clock jumps
  forward and connections it held are gone. That is why suspend is used only
  on idle replicas.

## Verified on real Fly (2026-11-28)

A gateway from the `ghcr.io/graphrt/graphrt:0.6.3-gateway` image ran as its
own Fly app (`sin`, 256 MB, public on 443) with `kind: fly` for a second app
holding the pool, and `graphrt deploy --target fly --config gateway.yaml
--gateway https://<gateway app>.fly.dev` deployed `examples/chatbot.yaml` in an
image based on the same one (`pool_size` 1, `--secret
GRAPHRT_GATEWAY_KEYS=env:…`, `--secret OPENAI_API_KEY=env:…`):

- The deploy wrote the secrets in one call and created the pool Machine with
  `skip_launch` (stopped). The gateway found it by its metadata, started it,
  and reached it over 6PN (`[fdaa:…]:8080`). The agent had both secrets (HMAC
  calls accepted, OpenAI answered).
- A run through the gateway that woke the stopped pool Machine took 4.0 to
  7.0 s end to end, model call included. The next run took 0.7 s.
- Found and fixed there: the deploy put the whole command into `init.cmd`, so
  `graphrt serve …` ran as `graphrt graphrt serve …` (exit code 2, the gateway
  answered `no replica accepted the run: Connection refused`). The program
  now goes to `init.entrypoint`. A command written as `serve …` also works.

## Verified on real Fly again (2026-12-12, graphrt 0.17.0)

Run again with the release binary of graphrt 0.17.0 and the image
`ghcr.io/graphrt/graphrt:0.17.0` (and its `-gateway` flavour for the gateway),
in a Fly organization of the maintainers, region `sin`. The gateway ran as its
own Fly app (256 MB, shared CPU, public on 443 with an IPv6 address) with
`api_base_url = "http://_api.internal:4280"`. `graphrt deploy --target fly`
ran on a laptop against the public API and the public gateway URL, with a
pool of one Machine (`shared`, 256 MB) for the workflow of three nodes (`start`,
`llm`, `answer`) and the model `gemini-3.1-flash-lite` on Vertex AI, reached
with a short lived OAuth token written as a Fly secret by `--secret
GOOGLE_OAUTH_ACCESS_TOKEN=env:...`.

| What | Measured |
| --- | --- |
| `graphrt deploy` (secrets in one call, pool Machine created with `skip_launch`) | 6.9 s |
| First run on a stopped pool Machine, model call included | 7.1 s |
| Warm run | 0.8 s |
| Release after `idle_timeout_secs: 60` | Machine `suspended` 62 s after the last run |
| Run that resumes a suspended Machine, model call included | 2.52 s, 2.07 s, 2.01 s, 1.97 s and 2.02 s (n = 5), so 1.2 to 1.7 s more than a warm run |
| Streaming (SSE) run through the gateway and 6PN | succeeded |
| Without a client key | `401` |

The resume time is above the 800 ms target of the table at the top of this page.

Confirmed on the real API: the secrets bulk update reaches Machines created
with `skip_launch`, the metadata filter finds the pool, and `suspend` is accepted for a guest of 256 MB.

Findings:

- An agent that exits at start (here a workflow file the image could not read)
  makes the gateway answer `no replica accepted the run: Connection refused`
  after 13.6 s, once per run. The Machine events show `exit_code 2` for each start.
- A per app deploy token could not be created from the token of the deploy
  shell (the API refused it), so that organization token also served the
  gateway.

Everything was removed afterwards (both apps, with their Machines, secrets, IPs
and registry images).

## Percentiles, retirement and drain (2026-12-12)

Measured with the same kind of setup (gateway as a Fly app in `sin`, a pool of
one Machine of 256 MB per deployment, a workflow that answers `ok` so no model
call is in the figures, the client on a laptop with about 90 ms of round trip,
which is also the warm figure). Each cycle waited until the gateway had released
the Machine (`idle_timeout_secs: 5`), read its state, and sent one run.

| What | Measured |
| --- | --- |
| Run on a suspended Machine (`release: suspend`), n = 50 | p50 1.19 s, p95 2.31 s, p99 4.73 s, max 6.31 s, min 0.77 s |
| Run on a stopped Machine (`release: stop`), n = 50 | p50 1.24 s, p95 1.47 s, max 1.60 s, min 0.95 s |
| Warm run, n = 50 | p50 87 ms, p95 94 ms |
| Retirement: version `v2` superseded by `v3`, `GRAPHRT_GATEWAY_VERSION_RETENTION_SECS=90` | the Machine pool of `v2` was destroyed 2 minutes after the deploy of `v3` (`version_retired`, `version_retired_on_platform`) |
| SIGTERM with a run active (Machine stopped 25 s into a run of 100 s, `--drain-timeout 58s`) | the node did not finish in the drain time, the run was preempted and re-dispatched to the second Machine (epoch 2), the node ran again, `run_succeeded` after 189 s |

The resume of a suspended Machine is above the 800 ms target at p50 and at p95.
A stop and start is within its 2.5 s target. In these runs suspend was not
faster than stop at p50, and its tail was longer. The measurement does not say
where the time goes (the gateway's `start` and `wait` calls or the Machine).

Findings:

- A gateway Machine that is replaced loses its store when the store is on the
  Machine's disk (`/tmp/gateway.db` in the test): it forgot the versions it had
  registered, so it never retired the older pool. Put the store on a volume, or
  expect `graphrt deploy` to register the versions again.
- The Free plan of Fly allows 3 Machines, which limited the tests to a gateway
  and two pool Machines at a time.
- As on the other targets, the `answer` field of a run record can repeat the
  text of an answer node that ran again after a preemption (`waited waited
  100.0`). The `outputs` are exact.

## Not verified yet on real Fly

The Fly target ran on a real organization. How the provider tests run is
described in [CONTRIBUTING.md](../CONTRIBUTING.md#provider-conformance-tests).
Not measured yet:

- Suspend refusal: the real status and body for guests above 2 GB and for swap
  (assumed: a 4xx classified `Fatal` and a `stop` fallback).
- Rate limits during a wake storm (C1 with 20 or more Machines), and a 412 when
  someone else holds a lease.
- C6 and C7: long SSE over 6PN without buffering.
- C12: orphan Machines after a `kill -9` of the gateway.
- A per app deploy token for the gateway, and the gateway outside Fly over WireGuard.

## Size

Measured on macOS arm64 with the `min-size` profile. Each probe binary
exercises every trait method through `dyn Provider` / `dyn DeployDriver`
(`crates/graphrt-provider-fly/examples/size_*.rs`). The baseline is what the
gateway already links: tokio, reqwest + rustls, serde_json and the shared
`ProviderHttp`.

| Build | `.text` of the crate | Δ text+const+cstring | Δ file |
| --- | --- | --- | --- |
| run-time only (`--no-default-features`, gateway) | 40.0 KiB | **77.0 KiB** | 97.6 KiB |
| with `deploy` (CLI) | 72.6 KiB | 118.6 KiB | 146.3 KiB |

The §9 budget for this feature (`gw-fly`) is **80 KiB** of sections, and the gateway-only build fits it. The `deploy` driver belongs to the CLI build and is outside this budget. Mach-O pads segments to 16 KiB pages, which explains the gap between the section and file columns.

What kept it small:
- the Machine config read from the API stays opaque JSON, borrowed when a Machine is cloned;
- a wake tracks only `(id, 6PN IP)` of booting Machines;
- the start order is computed without a generic sort;
- the per-version locks are a short `Vec`, not a map;
- the metadata filter is a fixed query string;
- the 6PN address is checked by character set instead of linking an IP parser;
- the shared `ProviderHttp` does all retry and rate limiting.

The authoritative number is the Linux musl
gateway build, once the gateway exists.
