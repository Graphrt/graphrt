- `graphrt deploy --target lambda --direct --schedule JSON` (repeatable, and `--no-schedules`) runs an agent on a schedule
  with no one calling it: one EventBridge Scheduler schedule per `--schedule`, in a group of the function, calling its
  `live` alias with the run request an app would send. A fire is never retried. `--set scheduler_role_arn=ARN` names the
  role Scheduler uses (else the deploy makes one), `remove` deletes the schedules, and `deploy capabilities` lists
  `schedules` for the Lambda target. Fly.io and Cloud Run refuse the flag.
