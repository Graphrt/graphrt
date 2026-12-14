- Model nodes with `vision.enabled: true`: a selector that holds a value which
  is not a file (text, a number, JSON that only looks like a file value) fails
  the node with `invalid_input` instead of being ignored. Breaking for a
  workflow that pointed `vision` at such a value: it ran without an image
  before. A selector with no image at all calls the model as before and emits
  a `warning` progress event (`code: vision_no_images`), which `graphrt run`
  prints to stderr.
