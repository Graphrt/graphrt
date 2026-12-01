- `graphrt deploy capabilities`: `model_providers` lists `bedrock` (Claude and
  the other AWS Bedrock models), with `AWS_REGION`, the two credential sets an
  app may send (`env_one_of`: access keys, or `AWS_BEARER_TOKEN_BEDROCK`) and
  `targets` (Fly.io and Cloud Run; Lambda refuses `AWS_*` secrets). An app
  can now send the keys of a Bedrock backup model (`model.fallbacks`) to a
  direct deploy. A deployed server already built Bedrock from these variables.
