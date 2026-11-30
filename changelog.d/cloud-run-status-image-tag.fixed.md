- `graphrt deploy status --target cloud-run --direct`: `image` names the image
  with its tag (`…/graphrt:0.7.0`) instead of the digest Cloud Run reports for a
  revision, so a caller can tell which graphrt serves. New revisions carry the
  image in the `graphrt.dev/image` annotation; for older ones the tag comes from
  the service template when it is the serving version.
