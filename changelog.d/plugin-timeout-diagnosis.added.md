- A process plugin request that gets no answer in time, the `initialize`
  handshake included, says what the host saw at that moment: whether the
  process still runs or how it exited, whether the request was queued, being
  written or written and flushed, the last bytes read from the plugin's
  stdout (and whether a line was left without its newline) and the stderr
  tail. Behind the `timeout-diagnosis` feature of graphrt-plugin (on by
  default, off in the slim CLI builds).
