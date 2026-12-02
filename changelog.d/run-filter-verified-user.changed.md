- Rust API, breaking: `graphrt_core::store::RunFilter` gained
  `verified_user` (only runs started with that user's verified token, applied
  by `page_of`, so every `RunStore` built on it filters by it). A struct
  literal needs the field, or `..Default::default()`.
