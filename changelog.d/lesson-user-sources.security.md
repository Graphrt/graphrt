- Lessons keep users of different sources apart, as memory does since the
  previous change: the user of a lesson is `user/<sub>`, `api/<id>` or
  `channel/<channel>:<id>`, so a Telegram customer, a login and a backend
  user with the same id no longer read each other's lessons. Feedback of a
  verified author is `user/<sub>`, the owner's bare ids mean `api/<id>`.
  Lessons kept under a bare id move to the scoped id on the first run whose
  host names the source (audit `adopt`), and forgetting or erasing a scoped
  id forgets them too. They never merge into a scoped id that has lessons of
  its own. A lesson marks scoped ids (`ids_scoped`, and `author_unscoped`
  for another bare author), so an old bare id that reads like a scoped one
  is never that user's, and every author can still be forgotten. The author
  of feedback always carries the caller's source: an API key holder naming
  `user/bob` speaks for `api/user/bob`. See `docs/learning.md`.
- `graphrt run` and the embedding libraries (mobile, desktop) name their run's
  user `api` (`sys.user_source`) unless the caller sets it, so notes and
  lessons kept before sources move to `api/<id>` on the next run instead of
  staying out of reach.
