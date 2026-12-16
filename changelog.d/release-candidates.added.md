- Release candidates (`v1.0.0-rc.0`): the release workflow publishes one as a GitHub pre-release
  that never becomes "Latest", and leaves the image tags `latest`, `gateway`, `collab`, `python`
  and `<major.minor>`, the Homebrew formula and the npm dist-tag `latest` on the last full
  release. Its release notes name the version in every install command.
