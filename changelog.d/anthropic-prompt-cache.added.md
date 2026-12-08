- Anthropic prompt caching: a system prompt of 4,000 characters or more is sent as a block with
  `cache_control: ephemeral` (`AnthropicConfig::cache_system`, on by default; the provider caches only above its own
  minimum and ignores the mark below it), so instructions sent again on every call of a conversation are read from
  the cache. `Usage` has `cache_read_tokens` and `cache_write_tokens` (counted in `prompt_tokens`, left out of JSON
  when zero).
