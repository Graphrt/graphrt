# Runtime skills

A runtime skill is a `SKILL.md` folder an `agent` node loads while it runs,
when a task needs it. The system prompt gets one line per skill (name and
description), and the model calls `load_skill` for the instructions. This is
not the skill you are reading now: these skills are for the agent you build,
and they live in the graphrt skill store (`~/.graphrt/skills`).

Runtime skills are in the release binaries. A build from source needs the
`skills` cargo feature (check `graphrt version`).

## Write one

<!-- check: file refund-policy/SKILL.md -->
```markdown
---
name: refund-policy
description: Decides whether an order can be refunded and how. Use when a customer asks for money back.
allowed-tools: orders/lookup
---

# Refunds

1. Look the order up before answering.
2. Orders older than 30 days get store credit. See references/table.md.
```

<!-- check: file refund-policy/references/table.md -->
```markdown
| Age of the order | Outcome |
| --- | --- |
| up to 30 days | refund to the original payment |
| over 30 days | store credit |
```

- `description` says what the skill does and **when** to use it. The agent
  sees only that line until it loads the skill.
- `allowed-tools` asks for tools as `provider/tool` or `provider/*`. Asking
  grants nothing: the person who installs the skill decides.
- Files under `scripts/` are never run. A skill only adds text.

`graphrt skill draft --model P/N --describe "..."` writes a first draft from
plain language, as a folder to review.

## Install and use it

<!-- check: sh -->
```sh
graphrt skill inspect ./refund-policy
# => refund-policy
graphrt skill install ./refund-policy --grant orders/lookup
graphrt skill list
# => refund-policy
```

| Grant | Effect |
| --- | --- |
| none | The skill loads, the tool is never offered. |
| `--grant orders/lookup` | Offered after the skill was loaded, every call waits for approval. |
| `--allow orders/lookup` | Offered after the skill was loaded, calls run without asking. |

<!-- check: workflow refunds.yaml -->
```yaml
version: "1"
name: refunds
graph:
  nodes:
    - id: start
      type: start
    - id: agent
      type: agent
      model: { provider: openai, name: gpt-5.4-mini }
      instruction: "You are the support agent of the shop."
      query: "{{#sys.query#}}"
      skills: [refund-policy]
    - id: answer
      type: answer
      answer: "{{#agent.text#}}"
  edges:
    - { source: start, target: agent }
    - { source: agent, target: answer }
```

A listed skill that is not installed fails the node with `skill_not_found`.
Update a skill with `graphrt skill install ./refund-policy --replace`: grants
are not carried over. The signed catalog has ready skills:
`graphrt skill search refund`, `graphrt skill install <name>`.
