- `llm` node: `grounding` checks an answer against its sources (`facts`, the
  node's `context`, numbers of the `customer`) before it leaves the node:
  sentences that state a number, a day, an address, words or a premise the
  sources do not hold are left out, and with nothing the facts hold left the
  answer is the `fallback` (`grounded: false`). `confirm: model` asks the model,
  by fact number, about sentences only the word check doubted. New public
  module `graphrt_core::grounding` (`check`, `Review`, `Sources`).
