// Runs fixtures/parity/community-manifest.json against community-manifest.mjs of Graphrt/graphrt-plugins, the
// implementation the Rust rules of `graphrt-plugin-scan` mirror.
//
//   node run-node.mjs path/to/graphrt-plugins/scripts/lib/community-manifest.mjs
//
// Exits 1 when the Node rules and the fixture disagree (the Rust side runs the same file in tests/parity.rs).
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const [, , modulePath] = process.argv;
if (!modulePath) {
  console.error("usage: node run-node.mjs <community-manifest.mjs>");
  process.exit(2);
}
const { findCommunityRuntimeProblems, findCommunityTextProblems } = await import(pathToFileURL(modulePath).href);
const fixture = JSON.parse(readFileSync(join(dirname(fileURLToPath(import.meta.url)), "community-manifest.json"), "utf8"));
let failures = 0;
for (const entry of fixture.cases) {
  const expected = entry.node_expect ?? entry.expect;
  const runtimeOk = findCommunityRuntimeProblems(entry.manifest).length === 0;
  const textOk = findCommunityTextProblems(entry.plugin, entry.manifest, null).length === 0;
  if (runtimeOk !== expected.runtime_ok || textOk !== expected.text_ok) {
    failures += 1;
    console.error(`${entry.name}: runtime_ok ${runtimeOk} (want ${expected.runtime_ok}), text_ok ${textOk} (want ${expected.text_ok})`);
  }
}
console.log(`${fixture.cases.length - failures} of ${fixture.cases.length} cases agree`);
process.exit(failures === 0 ? 0 : 1);
