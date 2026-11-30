- `graphrt run` without `--workflows` reads the workflows a run starts
  (`subagents` of an agent, `workflow` nodes) from the folder of the workflow
  file, by name, instead of refusing to start. Only the workflows it reaches
  are read. `--workflows DIR` still links every workflow file of `DIR`.
