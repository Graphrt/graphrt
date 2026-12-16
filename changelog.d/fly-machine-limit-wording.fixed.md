- `graphrt deploy --target fly --direct`: a deploy on Fly's Free plan frees the
  oldest standby version again when the organization is at its 3 Machines.
  Fly now words that refusal `The Free plan is limited to 3 Machines`, which
  graphrt did not recognise, so the fourth version failed with `fly_api`.
  After `--drop-store` the result reports no store, also when Fly still lists the
  deleted volume for a moment.
