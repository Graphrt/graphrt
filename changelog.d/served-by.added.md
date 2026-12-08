- The OpenAI-compatible provider reads the `x_graphrt` field a Graphrt router puts in its answer (the tier, the model
  that served, the model the call is priced as, whether a backup answered and why) and gives it as
  `ChatDelta::Served(ServedBy)`, which `collect` keeps in `ChatResponse::served`, so a host can log how a call was
  routed without a proxy.
