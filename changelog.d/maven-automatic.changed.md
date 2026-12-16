- Release: the Android SDK upload to Maven Central is `AUTOMATIC` (it was `USER_MANAGED`): Central
  publishes a validated bundle by itself and the job waits for `PUBLISHED`. The workflow
  `maven-publish.yml` publishes deployments that still wait as `VALIDATED` in the Central Portal.
