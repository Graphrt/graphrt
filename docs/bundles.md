# Bundles (`.grt`)

A bundle is one file holding everything a workflow needs. Build it once, then
run it on a laptop, in a container, behind `graphrt serve`, or inside a phone
app.

You can build one by hand or from a builder platform.

```sh
graphrt bundle build support.yaml -o support.grt     # package
graphrt bundle inspect support.grt                    # what's inside, does it run here?
graphrt run support.grt --input question="..."        # run it directly
graphrt serve bundles/                                # serve every .grt (and .yaml) in a directory
```

## What goes in

| Path | Content |
| --- | --- |
| `bundle.json` | Manifest: name, version, entry workflow, requirements, SHA-256 of every file |
| `bundle.sig` | Optional Ed25519 signature over `bundle.json` |
| `workflow.yaml` | The entry workflow |
| `workflows/` | The workflows its agents start as `subagents` |
| `plugins/<name>/` | Plugins: WebAssembly plugins are portable. Process plugins with a Python `environment` are recorded as provisioned (see [Python plugins](#python-plugins)). Other process and HTTP plugins are kept but flagged non-portable |
| `knowledge/` | Knowledge-base config, plus prebuilt memory-store files it references |
| `providers.json` | Prices for the host's model providers (`providers.md`), **never secrets** |
| `assets/` | Anything else (`--include dir`) |

`graphrt bundle build` reads the workflow, finds node kinds this build does not
provide, and automatically includes the WebAssembly plugins that provide them
(from `--plugins` and the usual plugin search paths). Process and HTTP plugins
are only included when passed explicitly with `--plugin <dir>`, and hosts that
cannot spawn processes (phones) refuse such bundles.

```sh
graphrt bundle build triage.yaml \
  --plugins ./plugins \
  --knowledge kb.yaml \
  --providers providers.yaml \
  --include ./prompts \
  --bundle-version 1.2.0 \
  -o triage.grt
```

- `--plugins`: where to look for WebAssembly plugins.
- `--knowledge`: ships the config and its memory-store file.
- `--providers`: prices only. Inline keys are rejected.
- `--include`: copied under `assets/prompts`.

## Subagents and budgets

An agent that lists `subagents` starts other workflows as tools, and a
`workflow` node runs one as a step. A bundle carries them: `graphrt bundle
build` reads the workflows the entry's agents list and its `workflow` nodes
run, and what those start in turn, from the entry's folder (or `--workflows
DIR`) by file name (`research` is `research.yaml`, `.yml` or `.json`), and
keeps each under `workflows/<file name>` with its skills and WebAssembly
plugins. A listed workflow that is not there stops the build, and so does a
subagent that names the workflow being bundled. `graphrt serve` and `graphrt
run` link them to the entry. They are not served on their own: a bundle adds
no endpoint besides its entry, its agents start only the workflows it
carries, and no other served workflow starts those. Each runs on the bundle's
services, with its own memory scope (its name).

Prompt messages that read their text from a file (`prompt_template[].file`)
and `code` nodes that read their source from one (`code: {file}`) are read
when the bundle is built: the bundle stores the document with the text in it
(as JSON), since the host has no folder to read the files from.

The budgets of every run of the bundle, child runs included, go in the
manifest's `limits`:

```sh
graphrt bundle build lead.yaml --providers providers.yaml \
  --max-tokens-per-run 50000 --max-cost-per-run 0.50 -o lead.grt
```

```json
"limits": { "max_total_tokens": 50000, "max_cost_micros": 500000 }
```

Cost is in the price unit of the bundled providers file (`prices` per model,
see `providers.md`), in millionths, so `--max-cost-per-run` needs
`--providers`. A budget of 0 is refused. A host that sets its own
`--max-tokens-per-run` or `--max-cost-per-run` gets the lower of the two. The
bundle's providers file may carry only prices (`providers: []` and a top level
`prices`, see `providers.md`): the host configures the endpoints and keys, and
the bundle's prices count its cost budget. A price the host's `--providers`
also gives is counted with the host's. Provider entries of the file are never
built: the host configures every provider the bundle needs. `graphrt bundle inspect` lists the
subagents and the budgets.

A bundle with `limits` is format 2: a runtime that does not know budgets
refuses it rather than run it without them. A bundle without `limits` stays
format 1, which every runtime reads. `limits` refuses fields it does not know,
so a new budget comes with a new format version.

## Requirements and compatibility

The manifest records what a host must provide:

- `node_kinds` — every node kind used (built-in or from plugins);
- `plugins` — bundled plugins, with runtime and portability, and the
  `environment` of Python process plugins (e.g. `python 3.12.8`);
- `providers` — model providers referenced (`model.provider`), configured by the host;
- `env` — declared environment variables (names only; values never travel);
- `graphrt` — the runtime version requirement: `>=major.minor` of the graphrt
  that built the bundle, or `>=` the highest `min_graphrt_version` of its
  plugins when that is newer (see
  [plugin-manifest.md](plugin-manifest.md#minimum-graphrt-version)). A
  pre-release of graphrt writes its whole version (`>=1.0.0-rc.0`), so it and
  every later version run the bundle. A pre-release is older than its release:
  `1.0.0-rc.0` refuses a bundle that needs `>=1.0`, and runs one that needs
  `>=0.18`.

`graphrt bundle inspect` (or `Bundle::check` in Rust) reports whether this build
can run the bundle after registering its WebAssembly plugins.

## Integrity and signatures

Opening a bundle always:

- rejects unsafe archives: absolute paths, `..`, backslashes, symlinks,
  duplicate entries, too many entries, oversized files and suspicious
  compression ratios (zip bombs);
- checks every file against its SHA-256 and rejects files not listed in the manifest.

Signatures make bundles verifiable wherever they land:

```sh
graphrt bundle keygen --out release.key           # prints the public key
graphrt bundle sign triage.grt --key release.key  # or: bundle build --sign-key release.key
graphrt bundle verify triage.grt --trust-key <public-key-hex>
graphrt run triage.grt --trust-key <public-key-hex>
```

When at least one key is trusted (`--trust-key`, or `$GRAPHRT_TRUSTED_KEYS`,
comma-separated), unsigned bundles and bundles signed by other keys are refused.
The signature covers `bundle.json`, which lists the hash of every file, so it
covers the whole bundle.

## Secrets

Bundles never carry credentials:

- providers files and plugin manifests with inline secrets (`api_key`,
  `token`, `password`, an `Authorization` header...) are rejected at build time;
- workflow `env` declarations carry names only;
- bundled WebAssembly plugins never receive plaintext secrets, env or network.

A bundle is foreign code, so the host decides what of its own it gets. A bundle
never chooses an endpoint or names a credential of the host:

- **Env.** A variable a bundle's workflow declares gets its value only when the
  host names it: `--bundle-env NAME` (repeatable) or `GRAPHRT_BUNDLE_ENV`
  (comma-separated) on `graphrt serve` and `graphrt run`. A direct deploy names
  the secrets it sets (`--secret`) there and in `GRAPHRT_BUNDLE_ENV_CREDENTIALS`,
  so a deployed bundle reads every one of them, also a name that reads like a
  credential (`GITHUB_TOKEN`, `TELEGRAM_*`): the owner sent it to an instance
  of that agent alone. On a server of its own, a credential of the host is
  refused even when named: model keys and
  settings (`OPENAI_*`, `ANTHROPIC_*`, `GEMINI_*`...), cloud credentials
  (`AWS_*`, `GOOGLE_*`, `AZURE_*`, `FLY_*`), `GRAPHRT_*`, channel tokens, and the
  variables the host's own providers file and knowledge config read. The host
  gives one all the same with `--bundle-env-allow-credential NAME` too (or
  `GRAPHRT_BUNDLE_ENV_CREDENTIALS`), and is warned that the bundle can send it
  anywhere. `graphrt deploy capabilities` lists the prefixes and names it
  treats as credentials (`agent_file.env.credential_prefixes`,
  `credential_names`). A variable not given stays
  empty, the host says so at start with how to give it, and a run that needs
  it (declared without a default) fails at its start with `env_refused`. A
  workflow file on the host is the host's own and reads what it declares.
- **Knowledge.** A bundle's knowledge config carries its stores (`memory` and
  `sqlite` files under `knowledge/`) and embedders, and the host fills what
  reaches a service:
  - an `openai` (or `openai-compatible`) embedder names `type`, `model`,
    `dimensions`, `batch_size`, `query_prefix` and `document_prefix` only: the host gives it the endpoint and key of its own
    `openai` provider (an `openai` entry of its `--providers`, else
    `OPENAI_API_KEY` and `OPENAI_BASE_URL`). A host without one refuses the
    bundle when it opens, naming what to set. A bundle built before this rule
    that names `base_url` and `api_key_env` is used when both are the host's
    own (a warning says they are deprecated), and refused otherwise.
    `graphrt bundle build` leaves them out, with a warning;
  - an `azure-openai` embedder names the same fields, its `model` being an
    embedding deployment: the host gives it its Azure OpenAI resource
    (`AZURE_OPENAI_ENDPOINT` and `AZURE_OPENAI_API_KEY`, the v1 API, the key
    in the `api-key` header), as for the `azure-openai` model provider. A host
    without both refuses the bundle when it opens, naming them;
  - an `ollama` embedder uses the host's local server, `local` and `hash`
    embedders run in the process (a `local` model comes from the host's model
    cache: no `path`, `cache_dir` or `endpoint`);
  - a store's file must exist when the bundle is built, so the bundle carries it;
  - rerankers, external retrievers, other store types (`qdrant`), `sources`
    and `sync_state` reach services or files the host configures
    (`--knowledge`), and are refused.
- **Providers.** A bundle's providers file brings prices only (`providers.md`).
  The host may refuse them too (`--no-bundle-prices`,
  `GRAPHRT_BUNDLE_PRICES=off`): only its own prices count then, and under a cost
  budget a model it does not price is refused (`price_missing`). A bundle price
  too low to be one is not used, with a warning: 0 for both input and output,
  a part below a thousandth of the cheapest the host gives that part for a
  model of the same provider (so a part of 0 only where the host prices that
  part for none of them), or below 0.001 per million when the host prices none.
  An unknown value of `GRAPHRT_BUNDLE_PRICES` turns bundle prices off.
- **Plugins, MCP, channels.** Only WebAssembly plugins load from a bundle by
  default (Python process plugins with `--bundle-process-plugins`, see
  [Python plugins](#python-plugins)). WebAssembly plugins get no env and no
  network. MCP servers and channels come from the host's flags.

## Running bundles

- `graphrt run app.grt`: verifies the bundle, registers its WebAssembly plugins,
  and uses its knowledge config unless `--knowledge` is given (bundled configs
  are extracted to a private temporary directory). Its providers file brings
  prices only: the host configures every provider, endpoint and credentials
  (`providers.md`). A plugin already installed on the host with the same node kinds is
  used as is; bundled plugins never replace existing kinds.
- A bundle runs the workflows it carries, and only those: an agent of a bundle
  never reaches a workflow of the host by a subagent name. `graphrt run
  app.grt --workflows DIR` is refused (`--workflows` is for `graphrt bundle
  build`, and for plain workflow files), and `graphrt serve` links a bundle's
  agents to the bundle's own workflows.
- `graphrt serve dir/`: serves every `.grt` file (named after its file stem) next
  to plain workflow files. Services (providers, knowledge, MCP) come from the
  server's own flags, the bundle's providers file brings prices as for
  `graphrt run`.
- Phones and other embedded hosts: `Runtime.loadBundle(bytes, trustedKeys)` in
  the Kotlin / Swift bindings (`load_bundle` in Rust). Bundles needing process or
  HTTP plugins are rejected there.

## Python plugins

A process plugin with an `environment` (an exact Python version and a hashed
lockfile, [plugins.md](plugins.md#python-environments)) needs no Python on the
host: graphrt provisions it. `graphrt bundle build --plugin DIR` keeps such a
plugin with its lockfile, and the manifest records its environment, so `bundle
inspect` shows `plugin: acme 1.0.0 (process, python 3.12.8 provisioned by
graphrt, not on phones)` instead of `NOT portable`, and `Bundle::check` lists
it in `provisioned_plugins` instead of `non_portable_plugins`.

It is native code, so a host runs it only when told to:

```sh
graphrt run app.grt --bundle-process-plugins
graphrt serve ./bundles --bundle-process-plugins
```

The plugin is extracted to a private temporary directory, its environment
prepared (or found in `GRAPHRT_RUNTIME_DIR`) and its nodes and tools registered
like those of a host plugin. A host plugin of the same name wins. Without the
flag the run stops at the plugin's first node kind with a warning naming the
flag. Sign such bundles and run them with `--trust-key`, so only bundles from
your key run code on the host. Phones never run them (`Runtime.loadBundle`
refuses bundles with process plugins).

## Library API

```rust
use graphrt_bundle::{Bundle, BundleBuilder, OpenOptions};

let bytes = BundleBuilder::new("hello", "1.0.0")
    .workflow("workflow.yaml", std::fs::read_to_string("hello.yaml")?)?
    .plugin_dir(std::path::Path::new("plugins/text-tools"))?
    .build()?;

let bundle = Bundle::open(&bytes, &OpenOptions::default().trust_key("…hex…"))?;
let mut registry = graphrt_core::Registry::with_builtins();
bundle.register_wasm_plugins(&mut registry, &Default::default())?;
assert!(bundle.check(&registry).is_compatible());
let graph = graphrt_core::Graph::build(bundle.workflow(None)?, &registry)?;
```

## Format

A bundle is a zip archive (deflate) written deterministically: sorted entries,
fixed timestamps and permissions, so the same inputs produce the same bytes
(set `$SOURCE_DATE_EPOCH` to pin `created_at`). `format_version` is `1`; hosts
refuse bundles with a newer format.

## Skills in a bundle

In a build with the `skills` feature, `graphrt bundle build` packs every skill
the workflow's `agent` nodes list (`skills: [name]`), taken from the skill
store with the grants given there:

```text
skills/index.json            the skills, their grants, whether findings were accepted
skills/<name>/SKILL.md       the skill's files, exactly as installed
```

A listed skill that is not installed is an error at build time.

`graphrt run bundle.grt` installs the bundled skills into a new private store
and uses that store for the run, so the bundle behaves the same on a machine
that has other skills or none. Each bundled skill goes through the normal
install: validation, the scan, and the rule that a grant must name a tool the
skill asks for. A bundle that fails any of them does not run.

The grants travel with the bundle because they are its author's decision, like
the `tools` an agent lists in the same bundle. The manifest pins the index and
every skill file, so a signature covers them. Require signatures
(`GRAPHRT_TRUSTED_KEYS`) for bundles you did not build.

`graphrt serve` does the same for each bundle it serves, with the same install
gate. A bundle that fails it stops the server from starting. A served bundle
and the server's own skill store live side by side under these rules:

| Rule | Why |
| --- | --- |
| A bundle that brings skills runs on its private store and on no other | It behaves the same on every host, and it cannot pick up a skill, or a grant, that the server's owner gave to something else |
| An agent in such a bundle that lists a skill the bundle did not bring fails (`skill_not_found`) | Falling back to a server skill of that name would hand the bundle that skill's grants |
| The server's skills are not changed by serving a bundle | A bundle is not an install into the server |
| `/v1/skills` lists a bundle's skills under `bundled` and cannot change them | The bundle pins them. To change one, build the bundle again |
| A grant in a bundle must name a tool the skill asks for | The same rule as for every install |
| The grants of each bundled skill are printed when the server starts | They came with the bundle, so the operator sees them every time |
| A bundle without skills uses the server's store, like a plain workflow file | Nothing was brought, so there is nothing to isolate |

A grant in a bundle reaches no tool the bundle could not already use: its
workflow may list any tool of the host in an agent's `tools`. A bundled skill
is recorded with `origin.verified: true` only when the bundle is signed by a
trusted key. See [skills.md](skills.md).
