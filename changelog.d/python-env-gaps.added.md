- Python plugins in more places: `environment.lockfile` may point at the
  project's own `uv.lock` above the plugin (`../../uv.lock`) and the new
  `environment.python_path` puts directories such as `../../src` on
  `PYTHONPATH`, so a plugin inside a uv project needs no exported
  requirements file. `graphrt bundle build` copies both into the bundle.
- `graphrt.yaml`: `env_file: { path: ..., optional: true }` skips a missing env
  file, so one project config serves a laptop with the file and a container
  whose secrets are environment variables.
- `graphrt deploy --direct` (Fly.io, Cloud Run, Lambda) runs a bundle with
  Python plugins on `ghcr.io/graphrt/graphrt:<version>-python` with
  `--bundle-process-plugins`, and the release workflow publishes that
  `-python` image (distroless/cc with zlib and libcrypt) next to the others.
