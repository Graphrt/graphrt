# Proposal: usage telemetry schema 2 (outcome of runs)

Status: **proposal, waiting for the maintainer's approval**. Nothing here is implemented; no
binary sends any of it. This file is the text to review: what would leave a user's machine,
and the documentation that would change.

## Why

Schema 1 says how many runs an installation started (`runs`), not whether they worked. The
maintainer cannot see whether a release made runs fail more, or which kind of failure
dominates (a provider refusing a key, a workflow document that does not load, a tool node).

## What would be sent, and only this

Each entry of `days` gets four fields. Everything else of schema 1 stays as it is.

```json
{
  "schema": 2,
  "install_id": "9f3c2a71d04b8e65a1c7f2d390e4b6a8",
  "version": "2.2.0",
  "os": "linux",
  "arch": "aarch64",
  "build": "cli",
  "features": ["core", "llm", "http", "serve", "telemetry"],
  "days": [
    {
      "date": "2026-12-23",
      "runs": 42,
      "serve_requests": 1250,
      "runs_ok": 39,
      "runs_failed": 2,
      "runs_cancelled": 1,
      "failed_by_class": { "provider_auth": 1, "tool": 1 }
    }
  ]
}
```

| Field | Meaning |
| --- | --- |
| `runs_ok` | Runs that ended with the workflow's output. |
| `runs_failed` | Runs that ended with an error. |
| `runs_cancelled` | Runs stopped by the user, a signal or a client that went away. Not a failure. |
| `failed_by_class` | How many failed runs fell in each **class of a fixed list** below. A run counts in one class. Classes with zero are left out. |

`runs` keeps its meaning (runs started); a run still going when the day ends is counted in
`runs` only, so `runs_ok + runs_failed + runs_cancelled <= runs`.

### The fixed list of classes

The class is chosen by the type of the error, in code, never from its text. The message, the
node, the model, the provider's answer and any value of the run are never read for it.

| Class | When |
| --- | --- |
| `document` | The workflow document does not load or its graph is invalid. |
| `input` | The run's input does not fit the workflow's input. |
| `provider_auth` | A model provider refused the credentials (401, 403). |
| `provider_rate_limit` | A model provider answered 429 or a quota error. |
| `provider_unavailable` | A model provider did not answer, timed out or answered 5xx. |
| `provider_other` | Any other error of a model provider. |
| `tool` | A tool node failed (HTTP request, code, MCP, files, connectors, plugins). |
| `timeout` | The run or one of its nodes hit its time limit. |
| `limit` | A budget, cost or step limit of the run stopped it. |
| `internal` | A bug of graphrt (a panic or an invariant). |
| `other` | Anything not above. |

A new class needs a new schema version: the collector refuses an unknown name.

## What does not change

- Off by default; `graphrt telemetry enable`, `GRAPHRT_TELEMETRY=1`, `DO_NOT_TRACK`, CI and
  "no endpoint" behave as today. `disable` deletes the install id and unsent counts.
- One report a day at most, the same endpoint, the same headers, the same egress policy.
- Never sent: workflow documents, node names, inputs, outputs, prompts, model names, error
  messages, file paths, host names, user names, IP addresses, environment variables.
- The library crates and the FFI library keep no telemetry.

## The collector

- Accepts schema 1 and schema 2 (old binaries keep reporting).
- New table, additive per install and day like `daily_counts`:

  ```sql
  CREATE TABLE IF NOT EXISTS daily_outcomes (
    install_id     TEXT NOT NULL CHECK (length(install_id) = 32),
    day            TEXT NOT NULL,
    runs_ok        INTEGER NOT NULL CHECK (runs_ok >= 0),
    runs_failed    INTEGER NOT NULL CHECK (runs_failed >= 0),
    runs_cancelled INTEGER NOT NULL CHECK (runs_cancelled >= 0),
    PRIMARY KEY (install_id, day)
  );
  CREATE TABLE IF NOT EXISTS daily_failures (
    install_id TEXT NOT NULL CHECK (length(install_id) = 32),
    day        TEXT NOT NULL,
    class      TEXT NOT NULL,
    count      INTEGER NOT NULL CHECK (count >= 0),
    PRIMARY KEY (install_id, day, class)
  );
  ```

- Validation stays strict: exactly the fields above, a class from the list, counts bounded,
  `runs_ok + runs_failed + runs_cancelled <= runs`, `failed_by_class` adding up to
  `runs_failed`.
- `GET /v1/summary` adds per day `runs_ok`, `runs_failed`, `runs_cancelled` and per class the
  failed runs, from schema 2 installs only, with how many installs sent schema 2 (the success
  rate is of those, never of all).

## Text that would change in docs/telemetry.md

In **Exactly what is sent**, the example becomes the schema 2 one above, and the table gains:

> | `days[].runs_ok`, `runs_failed`, `runs_cancelled` | How many of the runs of that day ended with their output, ended with an error, or were stopped. |
> | `days[].failed_by_class` | For the failed runs, how many fell in each class of a fixed list (`document`, `input`, `provider_auth`, `provider_rate_limit`, `provider_unavailable`, `provider_other`, `tool`, `timeout`, `limit`, `internal`, `other`). The class comes from the type of the error, never from its message. |

The sentence after the table becomes:

> That is all. Reports **never** contain workflow documents, node names, inputs, outputs,
> prompts, model names, error messages, file paths, host names, user names, IP addresses or
> environment variables. Of an error, only its class from the fixed list above is counted.

`graphrt telemetry status` keeps printing the next report verbatim, so a user sees the new
fields before anything is sent. The release notes say that the report gained these fields.

## Questions for the maintainer

1. Is the list of classes right, and is `runs_cancelled` worth sending?
2. Should schema 2 need a fresh `graphrt telemetry enable` from users who opted in to schema
   1, or does the opt in carry over (the release notes say what changed)?
