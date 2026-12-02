- Skills for coding agents in `skills/`: an entry skill plus
  `graphrt-workflows`, `graphrt-plugins`, `graphrt-agents` and
  `graphrt-debugging`, installed with
  `curl -fsSL https://raw.githubusercontent.com/Graphrt/graphrt/main/skills/install.sh | sh`
  into `~/.claude/skills` and `~/.agents/skills` (or `--project DIR`). Every
  example is validated or run against the binary in `cargo test`, see
  [docs/agent-skills.md](docs/agent-skills.md).
