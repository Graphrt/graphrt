- `graphrt gateway`: the `answer` of a run record no longer repeats the text of an
  answer node that ran again after a drain or a preemption. The text an
  interrupted execution had streamed for nodes it did not finish is dropped when the
  next execution starts. Found on ECS Fargate and Fly.
