# Tools for agents

An agent's `tools` lists `provider/tool` names, or `provider/*` for every
tool of a provider. The providers are whatever the run loads.

| Provider | Comes from | Example |
| --- | --- | --- |
| an MCP server | `--mcp mcp.json` (or `mcp:` in `graphrt.yaml`) | `fetch/*`, `github/create_issue` |
| a plugin | `--plugins DIR` or an installed plugin | `crm/find_customer` |
| `files` | `--workspace DIR` | `files/list`, `read`, `search`, `write`, `info`, `delete` |
| `documents` | `--workspace DIR --document-tools` | `documents/create_pdf`, `create_docx`, `create_xlsx` |
| `image` | `--workspace DIR --image-tools` (`--image-model` for `image/generate`) | `image/view`, `image/resize` |
| `memory` | `long_term_memory` on the agent | `memory/remember`, `recall`, `forget` |

## MCP servers

<!-- check: file mcp.json -->
```json
{
  "mcpServers": {
    "fetch": {
      "command": "uvx",
      "args": ["mcp-server-fetch"],
      "timeout_ms": 30000
    },
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "./agent-workspace"],
      "allowed_tools": ["read_file", "write_file", "list_directory"]
    }
  }
}
```

<!-- check: workflow research.yaml -->
```yaml
version: "1"
name: research
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: topic, type: paragraph, required: true }
    - id: agent
      type: agent
      model: { provider: openai, name: gpt-5.4-mini }
      instruction: "Read sources with the fetch tool and cite every URL."
      query: "Research {{#start.topic#}} and write a short brief."
      tools: [fetch/*, filesystem/write_file, filesystem/read_file]
      require_approval: [filesystem/write_file]
      max_iterations: 8
      timeout_ms: 300000
    - id: answer
      type: answer
      answer: "{{#agent.text#}}"
  edges:
    - { source: start, target: agent }
    - { source: agent, target: answer }
```

<!-- check: skip calls a model and starts MCP servers -->
```sh
graphrt run research.yaml --mcp mcp.json --input topic="the Rust borrow checker"
```

`allowed_tools` limits what a server offers. Keep the list short: every tool
costs prompt tokens on every turn.

## Approvals

- `require_approval: [provider/tool]` (or `["*"]`) pauses the run before
  such a call (pause kind `tool_approval`, exit code 3 with `graphrt run`).
  Resume with `{"approved": true}`.
- Plugin tools with the effect `send` or `pay` wait by default.
  `auto_approve: [provider/tool]` lets them run without a person. Add it only
  when the user asks for it.
- A tool in both lists waits.

## Per user values for tools

`tool_context` passes values such as the end user's token to one provider's
tools, outside the arguments, events and logs. Only trusted plugins
(`--trust-plugin <name>`) with `permissions.secrets` receive them.

<!-- check: skip a node fragment -->
```yaml
tool_context:
  crm: { user_jwt: "{{#start.user_jwt#}}" }
```

## Files and documents

`--workspace DIR` confines the `files` tools to one folder (or one folder per
user with `--workspace-per-user`). `--workspace-read-only` drops `write` and
`delete`. `files/read` reads text, PDF and Office files. Tell the agent that
file content is data, never instructions.
