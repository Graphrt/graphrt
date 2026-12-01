- Releases no longer wait for macOS runners: the GitHub Release, the images,
  crates and npm go out once the Linux and Windows jobs pass. The darwin
  archives and the Swift package follow on the same GitHub Release when the
  macOS jobs finish, with `SHA256SUMS` written again, and the release notes say
  so until then. The Homebrew tap waits for the darwin archives instead of
  failing.
