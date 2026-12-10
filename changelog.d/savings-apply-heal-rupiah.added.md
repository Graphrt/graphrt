- `graphrt savings --yes --apply` writes each `switch` of the advice into the workflow file: the
  node's model becomes the cheaper one. Only those words change (comments and the other nodes
  stay), and each change is checked by reading the file again, or nothing is written.
- `graphrt heal --max-cost-idr RP`: the most a healing may spend on the proposing model, in
  rupiah at the graphrt-router's price, turned into a token budget before any call.
