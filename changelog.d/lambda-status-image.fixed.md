- `graphrt deploy status --target lambda --direct` names `image`, the graphrt
  image the serving version was made from, tag included (`…/graphrt:0.8.0`), so
  a caller such as Graphrt Desktop can tell which graphrt serves. Lambda reports
  the ECR copy by digest only, so the deploy writes the image as the
  `graphrt.dev/image` label of the copy; copies made by an older graphrt are
  named from their `org.opencontainers.image.version` label (graphrt's published
  image of that release), else by the digest.
