- Direct deploys to AWS Lambda hold several named API keys. `graphrt deploy add-api-key NAME`, `revoke-api-key NAME` and
  `list-api-keys` manage them, a key is kept as a SHA-256 digest (`GRAPHRT_API_KEYS`) and shown once, the others keep
  working, and an older deployment keeps its plain key. `graphrt serve` admits every named key (features
  `named-api-keys`).
- `graphrt deploy --target lambda --direct --secret NAME=arn:aws:secretsmanager:...[#field]` keeps only the reference.
  `graphrt serve` reads the value from Secrets Manager when it starts (feature `secret-refs`), the role gets a
  `graphrt-secrets` policy for those ARNs, and a secret that cannot be read stops the start with the name, the ARN and
  the reason. See docs/deploy-direct-aws.md.
