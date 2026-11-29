- Forgetting a user (`graphrt learn forget --user`, `DELETE /v1/me/memory`)
  also drops their signals still waiting to be distilled, and forgetting a run
  drops its signals, so a later distill cannot bring back erased data.
- A signal queued before user sources keeps bare ids: one whose id reads like
  a scoped one (`user/bob` named with the API key) never becomes a lesson of
  that scoped user.
- A distill that runs while a user is forgotten never brings their lessons or
  signals back, and signals queued while a distill or a forget runs are kept.
  A forget also removes leftover copies of an unfinished write and unreadable
  queue lines that name the user or run.
- A lesson change that was written is reported as made when only its audit
  line fails: the failure goes to standard error and a forget answers with
  `audit_error` (`LessonStore::take_audit_error`).
