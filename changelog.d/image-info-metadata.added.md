- `image/info` returns a photo's capture time, orientation and compass heading
  with `metadata: true`, as a separate output read before the metadata is
  stripped, and its GPS position with `gps: true` only when the host allows it
  (`--image-gps`). `graphrt_image::read_metadata` reads the same fields from
  Rust. The EXIF reader has no dependency.
