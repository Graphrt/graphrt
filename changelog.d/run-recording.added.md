- `graphrt run --record FILE` keeps every call that leaves a run (model, tool,
  plugin and HTTP calls, with inputs and outputs, credentials and authorization
  headers removed) in one JSON Lines file, and `--replay FILE` serves them
  again: the same answers, no network, no cost. A call the recording does not
  have fails the run with the node and what differs. `--record-missing` makes
  those calls for real and adds them. Calls are matched on what they ask, not
  on times, UUIDs or model call ids. `--redact` and `--ignore` (or a
  `recording:` block in `graphrt.yaml`) name more fields to keep out of the file
  and to leave out of the comparison. New crate `graphrt-record` reads and
  writes the format ([docs/recording.md](docs/recording.md)). Behind the
  `record` feature, which the slim builds leave out.
