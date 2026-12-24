- `graphrt collab`: the operator disables, enables and deletes accounts on a running server
  (preview admin API `POST /v1/admin/accounts/{id}/disable|enable|delete` for a client with the
  new `access: close`, and `graphrt collab admin`). A dry run shows what would happen, and the
  account's email or name must match. Disabling ends every sign in and open sync session at once
  and refuses sign in through an identity provider. Deleting also leaves every workspace and
  revokes the invites the account made, and is refused while it is the only owner of a workspace.
- `graphrt collab`: with the new `billing` config (off unless `billing.url` is set), disabling or
  deleting an account and deleting a team's workspace tell Graphrt billing
  (`POST /v1/service/closures`), which revokes that owner's API keys and deletes its stored
  provider keys. Closures are kept in `data_dir/closures/` and sent again with a growing pause,
  also after a restart, until billing answers (`GET /v1/admin/closures`,
  `POST /v1/admin/closures/retry`).
