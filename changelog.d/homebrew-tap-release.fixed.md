- The Homebrew tap (`brew install graphrt/graphrt/graphrt`) follows the
  releases again: the release workflow publishes the formula to
  Graphrt/homebrew-graphrt once the GitHub Release is out, after checking the
  four macOS and Linux archives against `SHA256SUMS`. The tap had stayed at
  0.6.2. A tap failure leaves the release green and shows as a warning in its
  summary, and `gh workflow run homebrew-tap.yml -f tag=vX.Y.Z` publishes the
  formula of an existing release.
