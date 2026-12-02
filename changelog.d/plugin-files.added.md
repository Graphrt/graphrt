- Plugins: `permissions.files: [read, write]` in a plugin manifest lets its
  nodes work on files. With `read`, file values in a node's config arrive with
  their bytes (a read only copy in a per request temporary directory for
  process plugins, inline base64 up to 4 MiB for HTTP and WebAssembly
  plugins), images after the same check as `vision` inputs. With `write`, a
  node returns `{"$file_out": {"path" | "data_base64", "name", "mime"}}` and
  the host keeps the file in the `--workspace` (in the run user's directory
  with `--workspace-per-user`, type checked against the bytes) and puts a file
  value in its place. `limits.max_file_bytes` (default 32 MiB) bounds each
  file. The Python, TypeScript and Rust SDKs add `read_file` / `readFile`,
  `file_out` / `fileOut` / `file_out_path` / `file_out_bytes` and the
  request's `output_dir`. Hosts announce the `node_files` feature.
