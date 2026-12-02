# Skills for coding agents

`skills/` holds [Agent Skills](https://agentskills.io/specification) for the
coding agent you build Graphrt projects with. They teach it to write
workflows, plugins and agents, and to debug them, with the installed
`graphrt` binary as the source of truth.

These are not the runtime skills an `agent` node loads while it runs
(`skills:` in a workflow, `graphrt skill`, see [skills.md](skills.md)). Do not
install them with `graphrt skill install`.

| Skill | For |
| --- | --- |
| `graphrt` | The entry point: what Graphrt is, which skill to load next, how to check work against the binary |
| `graphrt-workflows` | Workflow YAML: built-in nodes, inputs and outputs, branches, iterations, sub workflows, `graphrt run`, `graphrt.yaml` |
| `graphrt-plugins` | Plugins in Python, TypeScript, Rust and WebAssembly: the manifest, `min_graphrt_version`, tool effects, tests, the graphrt-plugins catalog |
| `graphrt-agents` | The `agent` node: tools, approvals, runtime skills, knowledge from PDFs, memory, sub agents, providers |
| `graphrt-debugging` | Validation codes, run error types, plugins that do not load, `graphrt eval` and replayed model responses |

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/Graphrt/graphrt/main/skills/install.sh | sh
```

That copies the skills into `~/.claude/skills` and `~/.agents/skills`, for
every project. Most coding agents read one of the two. For one project only,
and with a starter `AGENTS.md`:

```sh
curl -fsSL https://raw.githubusercontent.com/Graphrt/graphrt/main/skills/install.sh | sh -s -- --project . --agents-md
```

| Option | Meaning |
| --- | --- |
| `--project DIR` | Install into `DIR/.claude/skills` and `DIR/.agents/skills` instead of the home directory. |
| `--agent claude\|agents\|all` | Only `.claude/skills`, only `.agents/skills`, or both (default). |
| `--ref REF` | A branch or release tag to download, for example `v0.11.0`. Default `main`. |
| `--from DIR` | Copy from a local `skills` directory (a checkout) instead of downloading. |
| `--agents-md` | Also write `AGENTS.md` into the `--project` directory, unless it has one. |
| `--uninstall` | Remove the Graphrt skills. Other skills are never touched. |

From a checkout: `sh skills/install.sh --project ~/code/shop`. An agent that
reads skills from another folder takes a plain copy of the `skills/graphrt*`
directories. On Windows, copy them by hand or run the script in Git Bash.

Run the installer again to update. It replaces only the directories named
`graphrt*`.

## How they stay correct

Every example in the skills runs against the binary of the same commit, in
`cargo test` (`crates/graphrt-cli/tests/agent_skills.rs`, which runs
`scripts/check-agent-skills.py`):

- Every YAML workflow is validated with `graphrt validate`, and the examples
  of errors must fail with the diagnostic code the skill names.
- The shell blocks marked as runnable are run in a scratch directory, and
  their output must contain what the skill says it prints (`# => ...`).
- Every `graphrt` command line in any shell block must name subcommands and
  flags that `--help` lists.
- Every code block carries a marker, so nothing goes unchecked by accident:
  `<!-- check: workflow NAME -->`, `invalid NAME CODE`, `file PATH`, `sh` or
  `skip REASON`.

A change to a node, a flag or an output name that a skill uses fails the
test until the skill is updated. Run it locally with:

```sh
cargo build -p graphrt-cli --features eval,skills
python3 scripts/check-agent-skills.py --graphrt target/debug/graphrt
```

## Changing a skill

- Keep `SKILL.md` short (under 500 lines). Details go to `references/*.md`,
  linked from `SKILL.md`.
- The frontmatter has `name` (the directory name) and a `description` that
  says what the skill does and when to use it.
- Show only fields and flags the binary has. Prefer an example the check can
  run without a model key. A block that cannot run (it calls a model or the
  network) gets `<!-- check: skip REASON -->`, and its workflow is still
  validated in a separate `workflow` block where possible.
- Bump `metadata.version` when the meaning of a skill changes.
