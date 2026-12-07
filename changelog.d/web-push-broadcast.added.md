- `WebPush::broadcast(message, is_urgent)` (cargo feature `web-push`) sends one JSON
  message of the host's own to every Web Push subscription and forgets the ones the push
  service says are gone, answering how many took it. Hosts that embed graphrt (Graphrt
  Desktop and Studio) use it for notices that are not about a run. `Notifier::notify` for
  run notices now goes through it, with the same messages as before.
