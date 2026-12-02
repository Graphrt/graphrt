- `graphrt collab`: web apps sign people in through the server.
  `auth.web_clients` registers a web app (e.g. Graphrt Studio) as a
  confidential client: its `redirect_uris` match exactly, and its server trades
  the code with `client_id` and `client_secret` (the config holds the secret's
  SHA-256). `GET /v1/auth/login` also takes `client_id` and `device_name`. In
  Rust: `client::Api::exchange_web_code`.
- `graphrt collab`: an app with its own axum server can serve the
  collaboration server inside it (`server::http::router` under the path of
  `public_url`, `server::http::start_housekeeping`).
- `graphrt collab`: `limits.by_workspace` gives some workspaces other project
  and member quotas (a bigger plan on a hosted server).
