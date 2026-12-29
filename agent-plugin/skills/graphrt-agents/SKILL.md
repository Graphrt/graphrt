---
name: graphrt-agents
description: Builds Graphrt agents, the agent node of a workflow with a model, tools from MCP servers, plugins and the built in file tools, approvals, runtime skills, knowledge bases from PDFs and documents, long term memory, sub agents and model providers. Use when the user wants an assistant, chatbot or tool using agent on Graphrt, or asks about providers, knowledge or runtime skills.
license: Apache-2.0
metadata:
  version: "1.0.0"
---

# Graphrt agents

An agent is an `agent` node inside a workflow: a tool calling loop that ends
when the model answers without a tool. Everything around it (inputs, checks,
approvals, outputs) is ordinary workflow, see `graphrt-workflows`.

## A chat agent

<!-- check: workflow support.yaml -->
```yaml
version: "1"
name: support
env:
  - { name: COMPANY, type: string, value: Acme }
graph:
  nodes:
    - id: start
      type: start
    - id: agent
      type: agent
      model: { provider: openai, name: gpt-5.4-mini }
      instruction: |
        You are the support agent of {{#env.COMPANY#}}.
        Answer from tool results only. Say so when you do not know.
      query: "{{#sys.query#}}"
      tools: [files/list, files/read, files/search]
      max_iterations: 8
      memory: { window: { enabled: true, size: 10 } }
    - id: answer
      type: answer
      answer: "{{#agent.text#}}"
  edges:
    - { source: start, target: agent }
    - { source: agent, target: answer }
```

<!-- check: skip calls a model -->
```sh
graphrt run support.yaml --env-file .env --workspace ./docs --workspace-read-only \
  --sys query="What is the refund window?"
```

The previous turns of a chat come in `sys.history` (`--sys 'history:=[...]'`,
oldest first, the current message is `sys.query`). `graphrt serve
--conversations` keeps them on the server.

## Decide with the user first

- **Model and provider.** Which provider and model, and where the key comes
  from. See [references/providers.md](references/providers.md).
- **Tools.** What the agent may read, write, send or pay. Tools that send or
  pay wait for a person by default. Never add `auto_approve` or a tool that
  deletes without asking.
- **Knowledge.** Which documents the agent answers from, and whether each
  user has their own.

## Building blocks

| Need | Use | Reference |
| --- | --- | --- |
| Tools of an MCP server | `--mcp mcp.json`, `tools: [server/*]` | [references/tools.md](references/tools.md) |
| Tools of a plugin | `--plugins DIR`, `tools: [plugin/tool]` | [references/tools.md](references/tools.md) |
| Read and write files, make PDFs, look at images | `--workspace DIR` (plus `--document-tools`, `--image-tools`), `tools: [files/*]` | [references/tools.md](references/tools.md) |
| A person approves a call | `require_approval: [provider/tool]` | [references/tools.md](references/tools.md) |
| Answer from PDFs and documents | a knowledge base, `knowledge-retrieval` before the agent | [references/knowledge.md](references/knowledge.md) |
| Instructions loaded on demand | runtime skills, `skills: [name]` | [references/runtime-skills.md](references/runtime-skills.md) |
| Remember a user across runs | `long_term_memory: auto` | [references/agent-node.md](references/agent-node.md) |
| Hand work to other workflows | `subagents: [{ workflow, description }]` | [references/agent-node.md](references/agent-node.md) |

Every field of the node: `graphrt nodes --kind agent`, and
[references/agent-node.md](references/agent-node.md).

## Checks before you hand it over

1. `graphrt validate <file>`. Validation does not check that tools, skills or
   MCP servers exist: a missing one fails the run with `tool_not_found`.
2. Run it once with the real model and the flags it needs (`--mcp`,
   `--plugins`, `--workspace`, `--knowledge`).
3. Record the run with a `replay` provider and add `graphrt eval` cases that
   assert the answer and the tools called (`trajectory:tool-used`), see
   `graphrt-debugging`.
4. Set budgets: `max_iterations`, `--max-tokens-per-run`,
   `--max-cost-per-run` (needs prices in the providers file).
