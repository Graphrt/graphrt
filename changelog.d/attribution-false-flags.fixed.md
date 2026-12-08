- The `attribution` check of `grounding` flags fewer true figures: a figure followed by a linking word and an entity
  ("938 followers in B", `link_words`: in, for, di, pada, untuk) is given to that entity, a number written as part of
  an entity's name ("Store 12" for "Store 12 Downtown", `skip.entity_numbers`) is no figure, and "versus", "compared",
  "sementara" and "dibandingkan" start a new clause like "while". `link_words: []` and `entity_numbers: false` give the
  old behaviour back.
