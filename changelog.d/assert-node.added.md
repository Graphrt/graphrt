- New `assert` node: a gate with checks (an expression each, `that`) that must
  be true. When one is not, the run stops with the message you wrote and the
  value the check saw (error kind `assertion_failed`, `graphrt run` exits with
  a code other than 0). When they hold, `results` and `notes` say what was
  verified. In the default CLI and with the `assert` feature of
  `graphrt-core`, left out of the slim builds.
