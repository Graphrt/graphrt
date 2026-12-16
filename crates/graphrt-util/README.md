# graphrt-util

> **Internal.** This crate is published because every other graphrt crate
> depends on it. Its API may change in any release: depend on it only with
> an exact version (`=x.y.z`). The stable Rust surface is `graphrt-core`,
> `graphrt-llm`, `graphrt-plugin-sdk` and `graphrt-bundle`, see
> [docs/stability.md](https://github.com/Graphrt/graphrt/blob/main/docs/stability.md).

Small helpers the graphrt crates used to copy between themselves. This crate
depends on no other graphrt crate, so every layer (core, channel, providers,
plugin scanner) can use it.

| Module | Feature | What |
|---|---|---|
| `hex` | always | lower case encode, decode of either case |
| `ct` | always | `constant_time_eq`, no early exit on a length difference |
| `retry` | always | `parse_retry_after` (`Retry-After` in whole seconds) |
| `digest` | `hmac` | `sha256_hex`, `hmac_sha256` over the `sha2` crate |
| `sigv4` | `sigv4` | AWS SigV4 header signing: `AwsCredentials`, `SigningRequest`, `authorization`, `amz_date` |
| `client` | `http` | `ClientOptions`: the one place a `reqwest::Client` is built |

Nothing here is a new primitive: SHA-256 is the `sha2` crate, the HMAC is the
RFC 2104 construction over it, tested against the RFC 4231 vectors.
