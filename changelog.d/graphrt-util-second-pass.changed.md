- The remaining copies of hex, HMAC-SHA256, constant time comparison and `reqwest`
  client builders in `graphrt-cli`, `graphrt-llm`, `graphrt-plugin`, `graphrt-console`,
  `graphrt-collab`, `graphrt-memory` and `graphrt-http` now use `graphrt-util`.
  Behavior is unchanged, with two public API effects: `graphrt_llm::bedrock::AwsCredentials`
  and `graphrt_provider_aws::auth::AwsCredentials` are now the same type
  (`graphrt_util::sigv4::AwsCredentials`), and the implicit Cargo feature `rustls` of
  `graphrt-llm` and `graphrt-plugin` is gone (use `http`, as before). The error text of
  a client that cannot be built is now `cannot build the HTTP client: ...` everywhere.
  The `Retry-After` readers of the LLM providers (`retry-after-ms`, fractions) and of the
  `http` node (capped at one hour) keep their own rules, now locked by tests.
