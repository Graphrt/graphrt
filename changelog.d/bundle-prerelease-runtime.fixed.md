- Bundles and a pre-release of graphrt (`1.0.0-rc.0`): `graphrt bundle build` wrote `>=1.0` as the
  runtime a bundle needs, which the pre-release itself is older than, so it refused every bundle
  it built. A pre-release now writes its whole version (`>=1.0.0-rc.0`), and a pre-release runtime
  is compared in version order: it runs a bundle of an older release and refuses one that needs
  its own release.
