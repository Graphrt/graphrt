// node --test tools/telemetry-collector/test
// The summary runs its SQL against SQLite (node:sqlite) with schema.sql, the shape of D1.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";

import worker from "../src/index.js";
import { handleSummary, parseQuery, signature, summary } from "../src/summary.js";

const KEY = "an-admin-key-of-at-least-32-characters-0001";
const NOW = new Date("2026-12-24T10:00:00Z");
const TODAY = "2026-12-24";

/** A D1 stand-in over SQLite: prepare(sql).bind(...).all() -> { results }. */
function d1() {
  const db = new DatabaseSync(":memory:");
  db.exec(readFileSync(new URL("../schema.sql", import.meta.url), "utf8"));
  return {
    sqlite: db,
    prepare(sql) {
      const statement = db.prepare(sql);
      return { bind: (...binds) => ({ all: async () => ({ results: statement.all(...binds).map((row) => ({ ...row })) }) }) };
    },
  };
}

const id = (n) => n.toString(16).padStart(32, "0");

function seed(db) {
  const report = db.sqlite.prepare("INSERT INTO reports VALUES (?, ?, ?, 'linux', 'x86_64', ?, '[]')");
  const counts = db.sqlite.prepare("INSERT INTO daily_counts VALUES (?, ?, ?, ?)");
  // Install 1 upgraded from 0.15.0 to 0.16.0 this week; 2 is on 0.15.0; 3 reported 20 days ago;
  // 4 is a maintainer's own install.
  report.run(id(1), "2026-12-20", "0.15.0", "cli");
  report.run(id(1), "2026-12-23", "0.16.0", "cli");
  report.run(id(2), "2026-12-22", "0.15.0", "docker");
  report.run(id(3), "2026-12-04", "0.14.0", "cli");
  report.run(id(4), "2026-12-23", "0.16.0", "cli");
  counts.run(id(1), "2026-12-22", 10, 100);
  counts.run(id(2), "2026-12-22", 5, 0);
  counts.run(id(4), "2026-12-22", 1000, 0);
  counts.run(id(3), "2026-12-03", 2, 0);
}

async function signed(path, { key = KEY, client = "hq", at = NOW, method = "GET" } = {}) {
  const timestamp = String(Math.floor(at.getTime() / 1000));
  const headers = {
    "x-admin-client": client,
    "x-admin-timestamp": timestamp,
    "x-admin-actor": "hq-system@catalystlabs.id",
    "x-admin-request-id": "req-1",
    "x-admin-reason": "",
  };
  headers["x-admin-signature"] = await signature(key, { timestamp, method, pathAndQuery: path, actor: headers["x-admin-actor"], requestId: "req-1", reason: "" });
  return new Request(`https://telemetry.graphrt.com${path}`, { method, headers });
}

test("signs like the collaboration server (the vector of docs/collab.md)", async () => {
  const body = new TextEncoder().encode('{"status":"frozen"}');
  const got = await signature(KEY, { timestamp: "1797500000", method: "POST", pathAndQuery: "/v1/admin/x", actor: "ops@operator.example", requestId: "req-2", reason: "", body });
  assert.equal(got, "9912240ee709ea6eeeba0fc41e5ee8ceb9b58a0f2c185b0269311f17d3fc6ea1");
});

test("counts installs, versions and days, leaves out the excluded installs, never returns an id", async () => {
  const db = d1();
  seed(db);
  const got = await summary(db, TODAY, { days: 30, exclude: [id(4)] });
  assert.equal(got.active_7d, 2);
  assert.equal(got.active_30d, 3);
  assert.deepEqual(got.versions_7d, [
    { name: "0.16.0", installs: 1 },
    { name: "0.15.0", installs: 1 },
  ]);
  assert.deepEqual(got.builds_7d.map((b) => b.name).sort(), ["cli", "docker"]);
  assert.deepEqual(got.per_day.find((d) => d.day === "2026-12-22"), { day: "2026-12-22", runs: 15, serve_requests: 100, installs: 2 });
  assert.equal(got.excluded_30d, 1);
  assert.equal(got.weeks[0].installs, 2);
  assert.equal(got.weeks[0].week_end, TODAY);
  assert.ok(!JSON.stringify(got).includes(id(1)), "no install id in the answer");
});

test("the route is not there without its secret, and refuses what is not signed by the client", async () => {
  const db = d1();
  seed(db);
  const absent = await worker.fetch(await signed("/v1/summary?days=30"), { DB: db });
  assert.equal(absent.status, 404);
  const env = { DB: db, SUMMARY_KEY: KEY, SUMMARY_CLIENT: "hq" };
  assert.equal((await handleSummary(await signed("/v1/summary?days=30", { key: "another-key-of-at-least-32-characters-01" }), env, NOW)).status, 401);
  assert.equal((await handleSummary(await signed("/v1/summary?days=30", { client: "other" }), env, NOW)).status, 401);
  assert.equal((await handleSummary(await signed("/v1/summary?days=30", { at: new Date(NOW.getTime() - 600_000) }), env, NOW)).status, 401);
  const ok = await handleSummary(await signed(`/v1/summary?days=30&exclude=${id(4)}`), env, NOW);
  assert.equal(ok.status, 200);
  assert.equal((await ok.json()).active_7d, 2);
  assert.equal((await handleSummary(await signed("/v1/summary?days=31"), env, NOW)).status, 400);
});

test("reads the days and the installs to leave out strictly", () => {
  assert.deepEqual(parseQuery(new URL("https://x/v1/summary"))[0], { days: 30, exclude: [] });
  assert.equal(parseQuery(new URL("https://x/v1/summary?exclude=abc"))[0], null);
  assert.equal(parseQuery(new URL(`https://x/v1/summary?exclude=${Array.from({ length: 51 }, (_, i) => id(i)).join(",")}`))[0], null);
});
