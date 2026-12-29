# The `agent` node

`graphrt nodes --kind agent` lists every field of the installed build.
`docs/workflow-format.md` in the Graphrt repository explains each one.

| Field | Meaning |
| --- | --- |
| `model` | `{ provider, name, completion_params, fallbacks }` |
| `instruction` | The system prompt, a template. |
| `query` | The user message, a template, usually `{{#sys.query#}}` or a start input. |
| `tools` | `provider/tool` or `provider/*` names. |
| `max_iterations` | Model turns. The last one runs without tools and answers. |
| `max_tool_calls_per_turn`, `parallel_tool_calls` | Limits of one turn. |
| `require_approval` | Tools that pause the run before every call, or `["*"]`. |
| `auto_approve` | `send` and `pay` tools that may run without a person. |
| `memory` | `{ window: { enabled: true, size: N } }`: the last N turns of `sys.history`. |
| `tool_context` | Per run values for one provider's tools, outside the arguments. |
| `skills` | Installed runtime skills the agent may load. |
| `long_term_memory` | `auto`: notes per user the agent saves and recalls across runs. |
| `subagents` | Workflows the model may start as tools. |
| `context_window` | `auto` (default), `summarize` or `off`: what happens when the conversation outgrows the model. |
| `retry_safe_tools` | Tools called again when an attempt was cut while they ran. |

Outputs: `text`, `tool_calls`, `ui`, `files`, `iterations`, `usage`, and
`turn_digest` when tools were called.

## Memory and sub agents

<!-- check: file research-topic.yaml -->
```yaml
version: "1"
name: research-topic
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: question, type: paragraph, required: true }
    - id: agent
      type: agent
      model: { provider: openai, name: gpt-5.4-mini }
      instruction: "Answer one research question in a short paragraph."
      query: "{{#start.question#}}"
    - id: end
      type: end
      outputs:
        - { variable: text, value_selector: [agent, text] }
  edges:
    - { source: start, target: agent }
    - { source: agent, target: end }
```

<!-- check: workflow lead.yaml -->
```yaml
version: "1"
name: lead
graph:
  nodes:
    - id: start
      type: start
    - id: lead
      type: agent
      model: { provider: openai, name: gpt-5.4-mini }
      instruction: "Split the request into questions and research each one."
      query: "{{#sys.query#}}"
      long_term_memory: auto
      subagents:
        - { workflow: research-topic, description: Researches one question and returns a short answer. }
      max_parallel_subagents: 4
      max_iterations: 10
    - id: answer
      type: answer
      answer: "{{#lead.text#}}"
  edges:
    - { source: start, target: lead }
    - { source: lead, target: answer }
```

- A sub agent is a workflow file next to this one (or in `--workflows DIR`).
  Its start variables become the tool's parameters, and its `end` outputs the
  tool result.
- `long_term_memory: auto` keeps notes per `sys.user_id`. Notes built from
  tool results wait for review. `require_approval: [memory/remember]` makes
  every write wait for a person.

## Budgets

Every model turn is charged to the run's token and cost budget
(`--max-tokens-per-run`, `--max-cost-per-run`). When the budget cannot afford
another tool turn, the agent answers without tools and ends with
`stopped_reason: budget`. When nothing is left, the run fails with
`limit_exceeded`.
