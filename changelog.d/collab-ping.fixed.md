- `graphrt collab`: the server and `LiveProject` ping an open sync session
  every 30 seconds, so a proxy in front (Cloudflare, a load balancer) no
  longer closes a quiet one. A session silent for 90 seconds is closed and the
  app reconnects.
