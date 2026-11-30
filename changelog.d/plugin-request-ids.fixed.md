- Plugin request ids are unique per host process. The `initialize` handshake
  and the first request to a process plugin no longer both get `r-1`, and a
  restarted plugin process never sees an id the old one saw. A request with
  the id of one still in flight on the same connection is refused instead of
  taking its answer, and a response to an unknown request id is logged as a
  warning (it was a debug line) and reaches no other request.
