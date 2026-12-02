# Publishing a plugin

## From your own repository

A plugin is a folder, so a git tag is a release:

<!-- check: skip installs from the network -->
```sh
graphrt plugin install https://github.com/acme/graphrt-acme --rev v1.2.0
graphrt plugin install https://github.com/acme/plugins --rev v1.2.0 --subdir acme
```

- Put `graphrt-plugin.json` at the repository root, or one folder per plugin.
- Vendor the SDK file (`graphrt_plugin.py`, `graphrt-plugin.mjs`).
- Commit compiled binaries or document the build step, and pin them with
  `checksums`. `graphrt plugin install` verifies them before copying, and the
  host before every start.

## The graphrt-plugins catalog

Plugins in the catalog install by name (`graphrt plugin install open-meteo`),
from a signed index. The catalog lives in
<https://github.com/Graphrt/graphrt-plugins>, and its `CONTRIBUTING.md` is
the contract: read it before you open a pull request. The parts that most
often send a pull request back:

- **One plugin per pull request**, a conventional commit title
  (`feat(acme): add Acme CRM plugin`). Maintainers tag and publish, never the
  contributor.
- **Files**: `graphrt-plugin.json`, the code, `README.md` (overview,
  environment variables, credentials, scopes, pricing, agent policy, errors),
  `example.yaml` that runs a read operation as is, tests, an entry in
  `plugin-status.json` (`status`: `stable`, `beta` or `experimental`, and
  `tos_risk`), a row in the root README table and a display name in
  `plugin-names.json`. Node plugins in that repository are generated from
  `definition.mjs` with `npm run sync`: never edit generated files.
- **Agent safety**: irreversible and administrative operations (payments,
  deletes, mass sends) are node only, sends and posts from tools need an
  opt in environment variable, every tool that sends or pays declares
  `effects`, credentials come only from the environment.
- **Tests**: no network in unit tests, fake clients, placeholder secrets such
  as `"fake-token"`, and one live check with an invalid credential described in
  the pull request.
- **Versions**: start at `0.1.0`, bump the version for every change. A
  version whose `min_graphrt_version` is newer than the newest graphrt release
  is held back until that release is out.
- **Python plugins** use `environment` with a pinned Python and a hashed
  `requirements.txt`, and `min_graphrt_version` `0.11.0` or newer.
- **Community plugins** (released from your own repository, listed in
  `community-plugins.json`) must be Node.js process plugins for now.

Run the catalog's checks before you push:

<!-- check: skip runs inside a graphrt-plugins checkout -->
```sh
npm run sync && npm run check && npm test
graphrt validate acme/example.yaml --plugins .
graphrt run acme/example.yaml --plugins .
```

## Ready made agents

A catalog plugin may ship finished workflows that Graphrt Desktop offers while
the plugin is installed: `graphrt-agents.json` next to the manifest, listing
`{id, title, description, language, workflow}`. Those workflows may use only
`start`, `end`, `answer`, `human-input`, `template-transform`, `if-else`,
`variable-aggregator` and the plugin's own nodes, and every operation that is
not a read must sit behind a `human-input` step.
