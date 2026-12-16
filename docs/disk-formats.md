# Formats on disk

Graphrt keeps data in files and in one SQLite database. This page says what
each store looks like, which number marks its format, and what you can count
on when you move to a newer release. The steps to upgrade are in
[upgrading.md](upgrading.md), and what is stable is in
[stability.md](stability.md).

## What 1.x guarantees

For the stores in the first table below, from 1.0:

- **Every build reads every format version written by an older build**, back
  to 0.6.5. A store of an older version is brought forward when it opens, and
  nothing is converted in bulk.
- **A build refuses a store of a newer format version** with an error that
  names both versions and says `upgrade graphrt to open it`. It does not read
  it partly and it does not change a byte of it.
- **A minor or patch release only adds to a format**: a new optional field, a
  new file, a new table. It does not remove or rename what is there. When a
  release adds something an older 1.x build cannot read, it raises the format
  version, which makes the older build refuse the store in the way above
  instead of misreading it. The changelog says so under **Changed**.
- **A breaking change to a format waits for the next major version.**
- The format numbers and file names below are the contract. The fields inside
  the JSON files only grow, and tools that read them must ignore fields they
  do not know. Write to these stores through Graphrt (the CLI, the HTTP API or
  the library), not by hand.

## The stores

| Store | Where | Format version | Where the number is kept |
| --- | --- | --- | --- |
| Run store (directory) | `graphrt serve --store DIR`, `$GRAPHRT_STORE` | 1 | `DIR/format`, a number. Directories of 0.6 and older have no file, and opening one writes it |
| Gateway store | `store:` of `gateway.yaml`, SQLite | 1 | `PRAGMA user_version`. 0.6 left it at 0, and opening the database sets it to 1 |
| Paused run snapshots | in the run store and in the gateway store | 1 | `format` of each snapshot |
| Memory | `--memory-dir`, `$GRAPHRT_MEMORY_DIR`, `~/.graphrt/memory` | 1 | `format` of each `agent.json`, `notes.json` and graph file |
| Lessons | `$GRAPHRT_LEARNING_DIR`, `~/.graphrt/learning` | 1 | `schema` of each `lessons.json` |
| Skills | `--dir` of `graphrt skill`, `$GRAPHRT_SKILLS_DIR`, `~/.graphrt/skills` | 1 | `schema` of `index.json` |
| Collaboration server data directory | `data_dir` of `graphrt collab` | 1 | `data_dir/format`, a number. Servers up to 0.18 wrote no file, and opening one writes it |

### Run store (directory)

```
DIR/format                         1
DIR/runs/<run id>/record.json      the run: status, inputs, outputs, usage
DIR/runs/<run id>/events.jsonl     one event per line
DIR/runs/<run id>/snapshot.json    only while the run is paused
DIR/conversations/                 conversations (follow the run store)
```

A paused run of an older release resumes in a newer one when the workflow is
the same (its graph fingerprint is checked, as before) and the snapshot's own
`format` is one this build reads. The S3 layout (`--store s3://...`) is the
same as the directory's, but it has no `format` object and no test of its own,
so it is not part of this guarantee yet.

### Gateway store

One SQLite file with the tables `runs`, `events`, `snapshots`, `requests`,
`objects`, `outbox` and `meta`. Backups made by the gateway (`VACUUM INTO`)
keep `user_version`.

### Memory

```
DIR/<tenant or _>/<agent>/agent.json                      notes of the agent
DIR/<tenant or _>/<agent>/audit.jsonl                     what changed, and who changed it
DIR/<tenant or _>/<agent>/users/<hash of the user>/notes.json
```

### Lessons

```
DIR/<agent>/lessons.json     lessons, with where each came from
DIR/<agent>/audit.jsonl      the history of changes to them
```

### Collaboration server

```
data_dir/format                                           1
data_dir/signing.key                                      the key of access tokens, when none is given
data_dir/accounts/<account>.json                          accounts and their (hashed) refresh tokens
data_dir/audit/                                           the server's audit log
data_dir/workspaces/<ws>/workspace.json                   members, invites (hashed), projects
data_dir/workspaces/<ws>/audit/, secrets.json             the workspace's audit log, encrypted secrets
data_dir/workspaces/<ws>/projects/<p>/state.bin          the project, compacted
data_dir/workspaces/<ws>/projects/<p>/updates.log         updates since
data_dir/workspaces/<ws>/projects/<p>/versions/           index.json and <n>.bin
```

The guarantee covers what a server of 0.18 wrote (the fixture is the data of the 0.18.0 image). Copy `data_dir` before you try a new release.

### Skills

```
DIR/index.json               the installed skills, their files with a SHA-256 each, grants, on or off
DIR/skills/<name>/...        the files of each skill, exactly as installed
```

A file that changed after the install is refused when the skill loads
(`Tampered`), which keeps working across versions because the index pins the
hash of every file.

## Stores that are not covered yet

These carry a format number or follow another store, but have no fixture from
a released build yet, so they stay **preview** (see [stability.md](stability.md)):

| Store | Why not yet |
| --- | --- |
| Run store on S3 | Same layout as the directory, no format object, and no test against a real bucket |
| Knowledge base (SQLite vector store) | Has `schema_version` in `graphrt_meta` and a test that refuses a newer one, but no database written by a released build |

## How the upgrade is tested

Each store has a test that opens a copy of a store written by the **released
binaries** of three versions (0.6.5, 0.12.1 and 0.18.0, so a store passes
through the oldest, a middle and the newest release), reads what is in it, and
changes it:

| Store | Test | Fixtures |
| --- | --- | --- |
| Run store | `crates/graphrt-cli/tests/store_upgrade.rs` | `tests/fixtures/<version>/run-store`: one succeeded run and one run paused at its human input node, which is resumed |
| Gateway store | `crates/graphrt-gateway/tests/store_upgrade.rs` | `tests/fixtures/<version>/gateway.db`: the same two runs |
| Memory | `crates/graphrt-memory/tests/store_upgrade.rs` | `tests/fixtures/<version>/memory` |
| Lessons | `crates/graphrt-learn/tests/store_upgrade.rs` | `tests/fixtures/<version>/learning` |
| Skills | `crates/graphrt-skill/tests/store_upgrade.rs` | `tests/fixtures/<version>/skills` |
| Collaboration server | `crates/graphrt-collab/tests/store_upgrade.rs` | `tests/fixtures/0.18.0/data`, written by the `0.18.0-collab` image |

Every test also checks that a store of a newer format is refused and left
untouched, and that what this build writes carries its own format number.

`scripts/make-store-fixtures.sh <version>` writes the five stores of the first
rows with that release's own binaries (downloaded from GitHub Releases), so a
fixture is never made by the build it tests. When a release changes a store
format, add that release's fixtures in the same pull request.
