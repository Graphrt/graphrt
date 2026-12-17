# What each direct deploy target supports

`graphrt deploy capabilities` lists what each direct deploy target (Fly.io,
Cloud Run, Lambda) supports: credentials, flags, modes, serve features and
channels.

Apps that drive `graphrt deploy --direct` (the desktop app) read what a target
supports from one JSON object instead of `--help`:

```sh
graphrt deploy capabilities --json
```

```json
{
  "type": "result",
  "action": "capabilities",
  "schema_version": 1,
  "graphrt": "1.0.0-rc.0",
  "targets": [
    {
      "target": "lambda",
      "available": true,
      "docs": "docs/deploy-direct-aws.md",
      "schema": "docs/schemas/deploy-direct-aws.schema.json",
      "credentials": { "env": ["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY", "AWS_SESSION_TOKEN", "AWS_PROFILE", "AWS_REGION", "AWS_SHARED_CREDENTIALS_FILE"], "flags": ["--profile", "--region"] },
      "flags": ["--region", "--profile", "--app", "--image", "--secret", "--rotate-api-key", "--set role_arn=ARN", "--set scheduler_role_arn=ARN", "--schedule", "--no-schedules", "--drop-store"],
      "modes": ["scale-to-zero"],
      "default_mode": "scale-to-zero",
      "max_request_secs": 900,
      "named_api_keys": { "subcommands": ["list-api-keys", "add-api-key", "revoke-api-key"], "max_keys": 20 },
      "secret_refs": { "flag": "--secret NAME=arn:aws:secretsmanager:...[#field]", "read": "when the server starts, with the function's role" },
      "serve": ["chat", "cors-origin", "conversations", "monitor", "devices", "approvals", "expire-approvals", "push", "channel"],
      "store": { "kind": "s3", "features": ["conversations", "monitor", "devices", "push", "channel"], "drop_store": true, "requires_feature": "store-s3", "available": true },
      "memory": { "kept": false, "refused": "Lambda keeps no files between requests, and requests at once would write notes apart" },
      "channels": ["telegram", "whatsapp", "slack", "teams"],
      "channels_always_on": [],
      "channels_refused": ["telegram-polling", "slack-socket-mode"],
      "schedules": { "kind": "eventbridge-scheduler", "max": 20, "expressions": ["cron", "rate"] },
      "idle_cost": "none for the function, storage of the image and the store bucket"
    }
  ]
}
```

(`targets` holds `fly`, `cloud-run` and `lambda`, in that order.) Without
`--json` the command prints one line per target. It needs no credentials and
makes no network call. The schema is
[`schemas/deploy-capabilities.schema.json`](schemas/deploy-capabilities.schema.json).

| Field | Meaning |
| --- | --- |
| `schema_version` | changes only when a field changes meaning. Fields are only added, never renamed or removed |
| `available` | the target is in this build (cargo features `deploy-fly`, `deploy-cloud-run`, `deploy-aws`) |
| `schema` | the schema of the target's deploy and management JSON Lines |
| `credentials` | environment variables and flags the target reads credentials from |
| `flags` | flags only this target takes (besides the common `--deployment`, `--version`, `--json` and the `serve` flags) |
| `modes` | values of `--mode` |
| `max_request_secs` | longest request the platform serves, `null` for no limit |
| `named_api_keys`, `secret_refs` | Lambda only: several named API keys (the subcommands that manage them) and secrets kept in Secrets Manager as references. Absent in tools older than the field |
| `serve` | `graphrt serve` features a deploy can turn on (the flags without `--`) |
| `store` | where the features in `store.features` keep their state: a Fly volume, a Cloud Run bucket or the deployment's S3 bucket on Lambda. `drop_store`: `--drop-store` deletes it |
| `channels` | values of `--channel` |
| `channels_always_on` | channels that need `--mode always-on` |
| `channels_refused` | channels the target cannot run at all |
| `schedules` | the target runs the agent on a schedule with no one calling it (`--schedule`, Lambda): the `kind`, the most schedules a deployment may have (`max`) and the kinds of `expressions`. Absent when the target has none, and in tools older than the field |
| `memory` | whether the target keeps long term memory between instances (`kept`), in which directory of the store (`dir`), or why an agent that remembers is refused (`refused`, Lambda) |
| `agent_file` | (top level) what the agent file carries to every target: `subagents` and `limits` travel in a bundle (manifest `workflows` and `limits`), prices in its providers file, memory follows `long_term_memory` of the workflows |
| `model_providers` | (top level) the model providers a deployed server registers from its environment, with the variables each needs (`env`) and may read (`optional_env`): send a provider's keys as `--secret`s only when it is listed. `azure-openai` takes the resource endpoint and key; its model names are deployment names. `bedrock` takes `AWS_REGION` and one set of `env_one_of` (access keys, or a Bedrock API key), and lists `targets` (Fly.io and Cloud Run: Lambda refuses `AWS_*` secrets); a provider with `targets` goes only to those. Absent in tools older than the field |
| `model_fallbacks` | (top level) `true` when a deployed server asks a model step's backup models (`model.fallbacks`, docs/workflow-format.md "Fallback models") when its provider is down; send the keys of every backup provider too. Absent in tools older than the field |
