- `graphrt eval`: `transform` paths support `length`, the number of items of
  an array (`outputs.rows.length`), as workflow selectors do. The error for an
  unsupported path names `["key"]` access (`outputs.rows[0]["Auto ID"]`).
