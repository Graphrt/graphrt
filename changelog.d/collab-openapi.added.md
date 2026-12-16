- Collaboration server: the HTTP API has an OpenAPI file
  (`docs/schemas/collab-v1.openapi.json`) and a test that calls every route on a
  real server and checks each status and body against it. It is stable from 1.0,
  with the sync protocol `graphrt-collab.v1` and the data directory. The invite
  page, the sign in with an identity provider and the plugin services stay
  preview.
