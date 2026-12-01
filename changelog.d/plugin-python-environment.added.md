- Python plugins without Python on the host: a process plugin manifest can
  declare `environment: { python: "3.12.8", lockfile: requirements.txt }` (or a
  `uv.lock`). `graphrt run`, `serve` and `eval` provision it with a pinned,
  checksummed `uv`: the CPython build, then the locked wheels with
  `--require-hashes --only-binary :all:`, cached in `$GRAPHRT_RUNTIME_DIR`
  (default `~/.graphrt/runtimes`, a volume in containers).
  `GRAPHRT_RUNTIME_OFFLINE=1` forbids downloads, `graphrt plugin prepare` bakes
  environments ahead of time (an image build step), and the Dockerfile takes
  `RUNTIME_BASE=gcr.io/distroless/cc-debian12:nonroot` for the glibc these
  Python builds need. Bundles record the environment, `bundle inspect` shows
  such a plugin as provisioned instead of not portable, and `run` / `serve`
  load it from a bundle with `--bundle-process-plugins`. See
  `docs/plugins.md` ("Python environments") and `docs/deploy.md` ("Python
  plugins").
