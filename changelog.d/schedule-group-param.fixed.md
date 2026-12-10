- `graphrt deploy remove` (and a deploy that changes `--schedule`s) on Lambda listed the schedules with the parameter
  `GroupName`, which Scheduler ignores, so it counted the schedules of the default group (other people's) as the
  function's and tried to delete them, and every delete failed for lack of a client token. The list now names
  `ScheduleGroup`, a group that does not exist lists nothing, and deletes of a schedule or a group carry a client token
  (found on real AWS: the default group of an account with other schedules).
