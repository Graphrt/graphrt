- Releases start from CI: merging the `chore(release): X.Y.Z` PR tags `vX.Y.Z` and
  runs the release workflow (`release-tag.yml`), and every release deploys its
  `-collab` image to https://collab.graphrt.com with a backup first and an automatic
  rollback when `/v1/info` does not report the new version (`collab-deploy.yml`).
