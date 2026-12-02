/**
 * A verified user lists their own runs (`--verify-jwt`), against a real `graphrt serve`.
 */
import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { after, before, describe, test } from "node:test";
import { API_KEY, startServer, type TestServer } from "../../../../test-support/server.ts";
import { GraphrtClient, GraphrtError } from "../../src/client/index.ts";

const SECRET = "user-runs-test-secret";

let server: TestServer;

/** An HS256 token for `sub`, valid for an hour. */
function tokenFor(sub: string): string {
  const encode = (value: object): string => Buffer.from(JSON.stringify(value)).toString("base64url");
  const body = `${encode({ alg: "HS256", typ: "JWT" })}.${encode({ sub, exp: Math.floor(Date.now() / 1000) + 3600 })}`;
  return `${body}.${createHmac("sha256", SECRET).update(body).digest("base64url")}`;
}

function userClient(sub: string): GraphrtClient {
  return new GraphrtClient({ baseUrl: server.url, userToken: tokenFor(sub) });
}

before(async () => {
  server = await startServer(
    [
      "--input-header",
      "user_jwt=X-User-Authorization",
      "--verify-jwt",
      "user_jwt",
      "--jwt-secret-env",
      "TEST_JWT",
    ],
    { env: { TEST_JWT: SECRET } },
  );
});

after(async () => {
  await server.stop();
});

describe("a user's runs", () => {
  test("a user token lists the runs of that user only", async () => {
    const alice = userClient("alice");
    const bob = userClient("bob");
    const first = await alice.run("mine", { inputs: { note: "one" } });
    const second = await alice.run("mine", { inputs: { note: "two" } });
    const bobs = await bob.run("mine", { inputs: { note: "three" } });

    const page = await alice.listRuns({ workflow: "mine", limit: 1 });
    assert.deepEqual(
      page.runs.map((run) => run.run_id),
      [second.run_id],
    );
    assert.equal(page.runs[0]?.answer, "noted two");
    assert.equal(page.runs[0]?.user_id, undefined, "cut down as getRun is");
    const cursor = page.next_cursor;
    assert.ok(cursor, "a second page follows");
    const rest = await alice.listRuns({ workflow: "mine", cursor });
    assert.deepEqual(
      rest.runs.map((run) => run.run_id),
      [first.run_id],
    );
    assert.equal(rest.next_cursor ?? null, null);

    const theirs = await bob.listRuns();
    assert.deepEqual(
      theirs.runs.map((run) => run.run_id),
      [bobs.run_id],
    );
    // The API key still lists every run.
    const all = await new GraphrtClient({ baseUrl: server.url, token: API_KEY }).listRuns({
      workflow: "mine",
    });
    assert.equal(all.runs.length, 3);
  });

  test("an invalid user token is refused", async () => {
    const forged = new GraphrtClient({ baseUrl: server.url, userToken: `${tokenFor("eve")}x` });
    await assert.rejects(forged.listRuns(), (error: unknown) => {
      assert.ok(error instanceof GraphrtError);
      assert.equal(error.status, 401);
      return true;
    });
  });
});
