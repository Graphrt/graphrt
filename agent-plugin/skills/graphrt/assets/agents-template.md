# Agent notes

This project runs on [Graphrt](https://github.com/Graphrt/graphrt). Workflows
are YAML files in `workflows/`, run by the `graphrt` binary.

- Install the Graphrt skills for coding agents once:
  `curl -fsSL https://raw.githubusercontent.com/Graphrt/graphrt/main/skills/install.sh | sh`
- Check a node kind or field with `graphrt nodes --kind <kind>` before using it.
- After every change to a workflow: `graphrt validate workflows/<name>.yaml`.
- Tests: `graphrt eval evals/<suite>.eval.yaml`.
- Model keys live in `.env` (chmod 600). Never print, commit or log them.
- Ask before adding a tool that sends messages, pays or deletes, and before
  switching the model provider.
