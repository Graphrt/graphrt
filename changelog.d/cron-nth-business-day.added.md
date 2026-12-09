- Schedules (`crons[].schedule` of the gateway and `schedule: { cron: ... }` of
  a knowledge source) take `W#N` in the day-of-month field: the Nth business
  day (Monday to Friday) of the month in the time zone of the schedule.
  `0 8 W#2 * *` fires at 08:00 on the second business day of every month. A
  month with fewer than N business days is skipped, and public holidays are
  not known. The Quartz forms `15W` and `LW` (nearest business day) are not
  supported and are refused with a message that names `W#N`. See "Schedule
  syntax" in `docs/gateway.md`.
