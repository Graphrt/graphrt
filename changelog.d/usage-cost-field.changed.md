- Rust API: `graphrt_core::event::Usage` gained `cost_micros`,
  `ToolOutput` gained `cost_micros`, `ToolCallContext` gained
  `remaining_cost_micros` and `graphrt_image::GenerateRequest` gained `images`.
  Struct literals of these types need the new field or `..Default::default()`.
