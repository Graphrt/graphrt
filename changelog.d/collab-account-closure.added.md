- `graphrt collab`: the operator disables, enables and deletes accounts on a running server
  (preview admin API `POST /v1/admin/accounts/{id}/disable|enable|delete` for a client with the
  new `access: close`, and `graphrt collab admin`). A dry run shows what would happen, and the
  account's email or name must match. Disabling ends every sign in (a refresh answers 401) and
  open sync session at once, refuses sign in through an identity provider, and refuses the open
  invites the account made. Deleting also leaves every workspace and revokes those invites, and
  is refused while it is the only owner of a workspace. Disabling an account made by an invite
  needs `final_for_invite_account` (`--final`), because it cannot sign in again after an enable.
- `graphrt collab`: with the new `billing` config (off unless `billing.url` is set, the token
  from `billing.token_env`), disabling or deleting an account and deleting a team's workspace tell
  Graphrt billing (`POST /v1/service/closures`), which revokes that owner's API keys and deletes
  its stored provider keys. Closures are kept in `data_dir/closures/` and sent again with a
  growing pause, also after a restart, until billing answers (`GET /v1/admin/closures` with
  counts, `POST /v1/admin/closures/retry`). `POST /v1/admin/closures` closes a team, or an owner
  removed before, at billing from the server. Failed and stuck closures are written to the log
  with the fixed word `collab_closure_stuck`.
- `graphrt collab`: while billing is configured an account deletes at most 20 workspaces a day.
