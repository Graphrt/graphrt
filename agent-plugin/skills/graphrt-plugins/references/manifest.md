# The plugin manifest

`graphrt-plugin.json` (or `.yaml`) at the root of the plugin folder. Unknown
keys are errors. The full specification is `docs/plugin-manifest.md` in the
Graphrt repository, with a JSON Schema in
`docs/schemas/plugin-manifest.schema.json`.

<!-- check: file acme/graphrt-plugin.json -->
```json
{
  "name": "acme",
  "version": "0.1.0",
  "description": "Lookups in the Acme CRM",
  "license": "Apache-2.0",
  "min_graphrt_version": "0.7.0",
  "runtime": "process",
  "command": "python3",
  "args": ["-u", "plugin.py"],
  "permissions": { "network": true, "env": ["ACME_API_KEY"], "secrets": false },
  "limits": { "timeout_ms": 30000, "max_concurrency": 4 },
  "nodes": [
    {
      "kind": "acme.find_customer",
      "title": "Find customer",
      "description": "Looks a customer up by email",
      "category": "integration",
      "config_schema": {
        "type": "object",
        "properties": { "email": { "type": "string", "description": "Email address (templates allowed)" } },
        "required": ["email"],
        "additionalProperties": false
      },
      "outputs": [
        { "name": "customer", "type": "object" },
        { "name": "found", "type": "boolean" }
      ],
      "handles": { "kind": "fixed", "handles": ["found", "missing"] }
    }
  ],
  "tools": [
    {
      "name": "find_customer",
      "description": "Find a customer by email address",
      "parameters": { "type": "object", "properties": { "email": { "type": "string" } }, "required": ["email"] },
      "effects": ["read"]
    },
    {
      "name": "send_invoice",
      "description": "Email an invoice to a customer",
      "parameters": { "type": "object", "properties": { "invoice_id": { "type": "string" } }, "required": ["invoice_id"] },
      "effects": ["send"]
    }
  ]
}
```

<!-- check: sh -->
```sh
graphrt plugin info acme --plugins .
# => acme.find_customer
```

## Top level

| Field | Notes |
| --- | --- |
| `name` | `[a-z0-9_-]`, 1 to 64 characters. The catalog allows only single hyphens, no `_`. Node kinds start with `<name>.` |
| `version` | Semver for the catalog. Bump it for every release. |
| `protocol_version` | `1`, the default. |
| `min_graphrt_version` | Oldest graphrt that loads the plugin, exactly `MAJOR.MINOR.PATCH`. Set it when you use a manifest field or behaviour a release added: `effects` needs `0.7.0`, files and Python plugins in the catalog need `0.11.0`. Leave it out when any graphrt that speaks protocol 1 works. |
| `runtime` | `process`, `http`, `wasm` or `mcp`. Fields of another runtime are errors. |
| `permissions` | `env` (variables passed to the process), `network` (informational for process plugins, a grant for WebAssembly), `secrets` (plaintext secrets, only for plugins the operator trusts with `--trust-plugin`), `files` (`read`, `write`), and for a process plugin the sandbox declarations `domains` (hosts it may connect to), `fs` (`read` and `write` folders), `exec` (`false`, a list of programs or `true`), `display` (`true`: the display server of the session, for a headed browser) and `secret_names` (only these secrets in plaintext). On Linux graphrt confines a plugin that declares `domains`, `fs` or `exec`: `fs` is enforced by the kernel, `domains` is a boundary when bubblewrap is installed (the plugin runs in a network namespace and the proxy is its only way out) and a guard for honest plugins otherwise (`--plugin-sandbox enforce` then refuses it unless `--plugin-sandbox-level guard`), and `exec` only keeps an honest plugin to what it declared. `graphrt plugin install` stops an update that asks for more permissions than the installed version was approved for (`--approve-permissions`, or `--approve-permissions="<line>"` per line), and does not load an installed folder that was changed to ask for more until `graphrt plugin approve <name>`. `--plugin-sandbox enforce` refuses plugins that declare none (`docs/plugin-sandbox.md`). |
| `limits` | `timeout_ms` (default 60000), `max_concurrency` (16), `max_message_bytes`, `max_file_bytes`. |
| `checksums` | `{ "relative/path": "<sha256>" }`, verified before every start. Must pin the entrypoint when present. |
| `nodes`, `tools` | Below. |

## Runtime fields

| Runtime | Fields |
| --- | --- |
| `process` | `command`, `args`, `env`, `inherit_env` (default `false`), `cwd`, `environment` (Python provisioned by graphrt) |
| `http` | `url`, `headers`, `bearer_token_env` |
| `wasm` | `module` (a `.wasm` file inside the plugin) |
| `mcp` | `mcp: { url, auth, approval, guide }`, no nodes or tools |

A relative `command` with a separator (`bin/plugin`) is resolved inside the
plugin folder and may not use `..`. A bare name (`python3`, `node`) comes from
`PATH`.

## Nodes

| Field | Notes |
| --- | --- |
| `kind` | `<name>.<kind>` |
| `title`, `description`, `icon` | Shown in builders and `graphrt nodes`. |
| `category` | `io`, `logic`, `transform`, `model`, `knowledge`, `integration`, `human`, `other` |
| `config_schema` | JSON Schema of the node config. Set `additionalProperties: false` so typos fail validation. Config keys cannot be `id`, `type`, `title`, `parent`, `retry`, `timeout_ms`, `on_error` or a reserved name (`disabled`, `cache`, `metadata`). |
| `outputs` | `[{ name, type, description, streaming }]` |
| `handles` | `{"kind": "single"}` (default), `{"kind": "fixed", "handles": [...]}` to branch, or `{"kind": "dynamic", "config_path": ...}` |

## Tools and effects

| Effect | For a tool that | Agent default |
| --- | --- | --- |
| `read` | reads data | runs |
| `write` | changes data its service keeps | runs |
| `send` | sends something to people or the public | waits for approval |
| `pay` | moves money | waits for approval |

Declare effects in the manifest even when the SDK also sends them: the host
keeps every effect the manifest declares. A workflow lets a `send` or `pay`
tool run without a person only by naming it in the agent's `auto_approve`.
