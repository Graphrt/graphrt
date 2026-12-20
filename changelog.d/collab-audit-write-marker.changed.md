- `graphrt collab`: a failed audit write logs `error: collab: collab_audit_write_failed (server)` or
  `(workspace <id>)`, a fixed marker to alarm on, in place of the plain warning. The hosted server can ship
  its log to CloudWatch (`deploy/collab/hosted/compose.awslogs.yaml`, only on a host set up for it).
