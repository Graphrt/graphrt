- `graphrt-cli` has two feature groups, `slim` (`serve`, `llm`, `plugins`: the smallest agent, the base of the size
  budgets) and `full` (the defaults plus `eval`, `online-eval`, `skills`, `learning`, `console`, `record` and `heal`:
  what the release binaries ship). A group builds exactly what listing its members builds, no feature changed its
  name or meaning, and the release workflow, the budgets and the chatbot image now name the group. The README of the
  crate lists the features.
