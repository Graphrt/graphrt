- `graphrt collab`: an operator's admin API, **preview** and off by default. With `admin.clients` in
  `collab.yaml` (an id and `key_env`, the variable that holds the key) the server answers
  `GET /v1/admin/stats`, `/v1/admin/accounts`, `/v1/admin/workspaces` and `/v1/admin/workspaces/{ws}`:
  read only lists of every account and workspace for the people who run a hosted server. Requests are
  signed (HMAC SHA-256 over the time, the method, the path, who asks and why), never a bearer token,
  and every call is in the server's audit log. Without a listed client the routes do not exist (404).
  An app that embeds the server passes the keys with the new `Server::open_with_admin_keys`.
