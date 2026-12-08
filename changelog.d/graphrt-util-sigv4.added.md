- `graphrt-util` gets the feature `sigv4` (module `sigv4`): AWS Signature Version 4
  header signing (`AwsCredentials`, `SigningRequest`, `canonical_request`,
  `authorization`, `amz_date`, `uri_encode`, `signing_key`). The two copies in
  `graphrt-llm` (Bedrock) and `graphrt-provider-aws` were the same code and are gone.
