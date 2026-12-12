- `graphrt gateway`: a run drained by SIGTERM (the agent pauses it at a node
  boundary with the reason `drained`) is re-dispatched to another replica. It
  stayed `paused` for good before, because only `external` and
  `gateway_disconnected` pauses were continued. Found on ECS Fargate and Fly.
