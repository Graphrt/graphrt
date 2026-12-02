- `image/generate` takes reference images: `images` lists up to 4 paths or
  file values of the workspace (a photo to edit, a person or a garment to
  keep). They pass the same gate as `vision` inputs and must be in the
  caller's view of the workspace (the user's own directory with
  `--workspace-per-user`). Gemini receives them as `inlineData` parts, the
  OpenAI images API as an edit (`/images/edits`).
- What a run cost is reported: `usage.cost_micros` of each node and of the
  run, in the terminal event, the blocking result and the run record, for
  priced model calls and priced tools.
- `per_image` prices in the providers file for the model of `--image-model`
  (one number, or a price per size with a `default`). Each image is charged to
  the run's cost budget, and under a cost budget an image the run cannot
  afford, or one without a price, is refused before the provider is called.
- The `tool` node takes `tool_context` (per-run values beside the arguments,
  as on the `agent` node), so a workflow can call the workspace tools of a
  `--workspace-per-user` server with the user's scope.
