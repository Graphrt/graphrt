- `--env-file` (`run`, `serve`, `eval`, `kb`) and the project config's
  `env_file` refuse, on Linux and macOS, a file that users other than its
  owner may read or change (any group or other permission bit), with an
  error that names the file and `chmod 600`, never a value. **Breaking** for
  env files of mode 644: run `chmod 600` on them, or pass
  `--allow-shared-env-file` (or `GRAPHRT_ALLOW_SHARED_ENV_FILE=1`) where the
  mode cannot change, such as a mounted container secret.
