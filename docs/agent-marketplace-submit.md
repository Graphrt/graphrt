# Submitting the Graphrt plugin to the Claude and Codex directories

Text and values to paste into the two submission forms. Both are manual, by an owner who is signed in.

| Field | Value |
| --- | --- |
| Name | Graphrt |
| Plugin id | `graphrt` |
| Repository | https://github.com/Graphrt/graphrt (public, default branch `main`, plugin in the subfolder `agent-plugin`) |
| Category | Development (Claude: `development`; Codex: `Coding`) |
| Icon | `agent-plugin/.claude-plugin/icon.png` (1024 x 1024 PNG, the Graphrt mark) |
| Website | https://graphrt.com |
| Privacy policy | https://graphrt.com/privacy |
| Terms of service | https://graphrt.com/terms |
| Support | https://github.com/Graphrt/graphrt/issues |
| License | Apache-2.0 |

**Short description** (under 30 characters for Codex): Build Graphrt workflows and agents

**Description**: Skills that teach your coding agent to write and debug Graphrt workflows, plugins and agents. Five
skills (`graphrt`, `graphrt-workflows`, `graphrt-plugins`, `graphrt-agents`, `graphrt-debugging`) load only when a
task needs them, and tell the agent to check its work against the installed `graphrt` binary: validate a workflow,
run it, read the error code. The plugin contains instructions only: no hooks, no MCP server, no scripts that run.

**Data handling**: The plugin collects, stores and sends nothing. It is plain text instructions. Commands the agent
runs on the user's machine (`graphrt validate`, `graphrt run`) are the user's own and are approved through the
agent's normal permission prompts.

**Test prompts** (Codex asks for positive and negative cases only for plugins with an MCP server, so these are
for reviewers of either directory):
- Use: "Write a Graphrt workflow that fetches a URL and summarizes it, then validate it."
- Use: "My Graphrt workflow fails with a validation error, help me fix it."
- Do not use: "Write a GitHub Actions workflow."

## Claude

1. Sign in at https://claude.ai/directory/manage, then **Submit new**, **Plugin bundle**.
2. Connect GitHub for the organization when the form asks (an OAuth sign-in only the owner can do).
3. Step 1: repository `Graphrt/graphrt`, open **Plugin in a subfolder or on another branch?** and set the path to
   `agent-plugin`, then **Validate**. Steps 2 to 6: paste the values above.
4. The default branch is tracked: new commits are scanned.

## Codex

1. Sign in at https://platform.openai.com/plugins as an organization owner or a member with the Apps Management Write role.
2. Zip the folder `agent-plugin/` (`cd agent-plugin && zip -r ../graphrt-plugin.zip .`) and **Upload new plugin**.
3. Resolve the automated checks, fill the review information from the table above, submit, then publish.
