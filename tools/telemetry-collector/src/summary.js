// The signed summary of the collector: aggregate numbers for the Catalyst Labs HQ dashboard, so
// HQ reads the telemetry without a Cloudflare API token (an API token that may read D1 reads
// every D1 database of the account, not this one alone).
//
// GET /v1/summary?days=30&exclude=<install id>,<install id>
//
// Signed like the admin API of the collaboration server (`hmac-v1`, docs/collab.md):
//
//   x-admin-client, x-admin-timestamp, x-admin-actor, x-admin-request-id, x-admin-reason,
//   x-admin-signature = hex(HMAC-SHA256(key, message))
//   message = "v1\n" timestamp "\n" METHOD "\n" path-and-query "\n" actor "\n" request-id "\n"
//             reason "\n" hex(SHA-256(body))
//
// The route exists only when the Worker has the secret `SUMMARY_KEY` (and `SUMMARY_CLIENT`, the
// id the caller signs as); without them it answers 404 like any unknown path. The answer holds
// counts only: no install id, no single report. `exclude` leaves out the installs of the
// maintainers themselves (at most 50 ids); they are not stored.

const MAX_SKEW_SECS = 300;
const MAX_EXCLUDE = 50;
const DAY_RANGES = [7, 14, 30, 90];
const WEEKS = 12;

const encoder = new TextEncoder();
const hex = (buffer) => [...new Uint8Array(buffer)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
const plain = (value, max) => typeof value === "string" && value.length > 0 && value.length <= max && /^[\x21-\x7e]+$/.test(value);

/** hex(SHA-256(bytes)). */
async function sha256Hex(bytes) {
  return hex(await crypto.subtle.digest("SHA-256", bytes));
}

/** The `hmac-v1` signature of one request (the same vectors as the collaboration server). */
export async function signature(key, { timestamp, method, pathAndQuery, actor, requestId, reason, body = new Uint8Array() }) {
  const message = `v1\n${timestamp}\n${method}\n${pathAndQuery}\n${actor}\n${requestId}\n${reason}\n${await sha256Hex(body)}`;
  const hmac = await crypto.subtle.importKey("raw", encoder.encode(key.trim()), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  return hex(await crypto.subtle.sign("HMAC", hmac, encoder.encode(message)));
}

/** Compares two strings in time that does not depend on where they differ. */
function sameText(a, b) {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i += 1) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}

/**
 * Whether `request` is signed by the summary client. `nowSecs` is the current time.
 *
 * @returns {Promise<string | null>} Why it is refused, or null.
 */
export async function verify(request, env, nowSecs) {
  const header = (name) => request.headers.get(name) ?? "";
  const client = header("x-admin-client");
  const timestamp = header("x-admin-timestamp");
  const actor = header("x-admin-actor");
  const requestId = header("x-admin-request-id");
  const reason = header("x-admin-reason");
  const given = header("x-admin-signature");
  if (!plain(client, 32) || !sameText(client, env.SUMMARY_CLIENT)) return "unknown client";
  if (!plain(requestId, 128)) return "x-admin-request-id is 1 to 128 printable characters";
  const [local, domain] = actor.split("@");
  if (!plain(actor, 200) || !local || !domain?.includes(".")) return "x-admin-actor is the email of who asks";
  if (reason.length > 1024 || /[\x00-\x1f\x7f]/.test(reason)) return "x-admin-reason is at most 1024 characters";
  if (!/^\d{1,12}$/.test(timestamp) || Math.abs(nowSecs - Number(timestamp)) > MAX_SKEW_SECS) return "stale or missing timestamp";
  const url = new URL(request.url);
  const expected = await signature(env.SUMMARY_KEY, {
    timestamp,
    method: request.method,
    pathAndQuery: url.pathname + url.search,
    actor,
    requestId,
    reason,
  });
  return sameText(given, expected) ? null : "the signature does not verify";
}

/** The days and the installs to leave out, from the query; `null` and why when they are wrong. */
export function parseQuery(url) {
  const days = Number(url.searchParams.get("days") ?? "30");
  if (!DAY_RANGES.includes(days)) return [null, `days is one of ${DAY_RANGES.join(", ")}`];
  const raw = url.searchParams.get("exclude") ?? "";
  const exclude = raw === "" ? [] : raw.split(",");
  if (exclude.length > MAX_EXCLUDE || !exclude.every((id) => /^[0-9a-f]{32}$/.test(id))) {
    return [null, `exclude is at most ${MAX_EXCLUDE} install ids of 32 hex digits`];
  }
  return [{ days, exclude }, null];
}

/** The day `n` days before `day` (YYYY-MM-DD, UTC). */
export function daysBefore(day, n) {
  const date = new Date(`${day}T00:00:00Z`);
  date.setUTCDate(date.getUTCDate() - n);
  return date.toISOString().slice(0, 10);
}

/**
 * The summary, from the D1 database `db`: counts of distinct installs and sums of the daily
 * counts, never a row of one install. `today` is the current UTC day.
 */
export async function summary(db, today, { days, exclude }) {
  const out = JSON.stringify(exclude);
  const since = daysBefore(today, days - 1);
  const weekSince = daysBefore(today, WEEKS * 7 - 1);
  const all = async (sql, ...binds) => (await db.prepare(sql).bind(...binds).all()).results ?? [];
  const kept = "install_id NOT IN (SELECT value FROM json_each(?1))";
  const [weeks, active, versions, builds, os, perDay, excluded] = await Promise.all([
    // Week 0 is the last 7 days, today included; week 11 the oldest.
    all(
      `SELECT CAST((julianday(?2) - julianday(received_day)) / 7 AS INTEGER) AS week,
              COUNT(DISTINCT install_id) AS installs
         FROM reports WHERE received_day >= ?3 AND received_day <= ?2 AND ${kept}
        GROUP BY week ORDER BY week`,
      out, today, weekSince,
    ),
    all(
      `SELECT COUNT(DISTINCT CASE WHEN received_day >= ?3 THEN install_id END) AS active_7d,
              COUNT(DISTINCT install_id) AS active_30d
         FROM reports WHERE received_day >= ?4 AND received_day <= ?2 AND ${kept}`,
      out, today, daysBefore(today, 6), daysBefore(today, 29),
    ),
    // What each install that reported in the last 7 days reported last.
    all(
      `SELECT version, COUNT(*) AS installs FROM (
         SELECT r.install_id, r.version FROM reports r
          WHERE r.received_day >= ?3 AND r.received_day <= ?2 AND ${kept.replace("install_id", "r.install_id")}
            AND r.received_day = (SELECT MAX(received_day) FROM reports x WHERE x.install_id = r.install_id AND x.received_day <= ?2))
        GROUP BY version ORDER BY installs DESC, version DESC LIMIT 20`,
      out, today, daysBefore(today, 6),
    ),
    all(
      `SELECT build AS name, COUNT(DISTINCT install_id) AS installs FROM reports
        WHERE received_day >= ?3 AND received_day <= ?2 AND ${kept} GROUP BY build ORDER BY installs DESC`,
      out, today, daysBefore(today, 6),
    ),
    all(
      `SELECT os AS name, COUNT(DISTINCT install_id) AS installs FROM reports
        WHERE received_day >= ?3 AND received_day <= ?2 AND ${kept} GROUP BY os ORDER BY installs DESC`,
      out, today, daysBefore(today, 6),
    ),
    all(
      `SELECT day, SUM(runs) AS runs, SUM(serve_requests) AS serve_requests, COUNT(*) AS installs
         FROM daily_counts WHERE day >= ?3 AND day <= ?2 AND ${kept}
        GROUP BY day ORDER BY day`,
      out, today, since,
    ),
    all(
      `SELECT COUNT(DISTINCT install_id) AS installs FROM reports
        WHERE received_day >= ?3 AND received_day <= ?2 AND install_id IN (SELECT value FROM json_each(?1))`,
      out, today, daysBefore(today, 29),
    ),
  ]);
  return {
    schema: 1,
    as_of_day: today,
    days,
    active_7d: active[0]?.active_7d ?? 0,
    active_30d: active[0]?.active_30d ?? 0,
    weeks: weeks.map((row) => ({ week_end: daysBefore(today, row.week * 7), installs: row.installs })),
    versions_7d: versions.map((row) => ({ name: row.version, installs: row.installs })),
    builds_7d: builds,
    os_7d: os,
    per_day: perDay,
    excluded_30d: excluded[0]?.installs ?? 0,
  };
}

const json = (status, body) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json", "cache-control": "no-store" } });

/** `GET /v1/summary`: 404 without the secret, 401 unsigned, 400 a wrong query, else the summary. */
export async function handleSummary(request, env, now = new Date()) {
  if (!env.SUMMARY_KEY || !env.SUMMARY_CLIENT) return new Response("not found", { status: 404, headers: { "content-type": "text/plain" } });
  if (request.method !== "GET") return new Response("use GET", { status: 405, headers: { "content-type": "text/plain" } });
  const refused = await verify(request, env, Math.floor(now.getTime() / 1000));
  if (refused) return json(401, { error: { code: "unauthorized", message: refused } });
  const [query, wrong] = parseQuery(new URL(request.url));
  if (query === null) return json(400, { error: { code: "invalid_request", message: wrong } });
  return json(200, await summary(env.DB, now.toISOString().slice(0, 10), query));
}
