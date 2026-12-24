import { alertName, codeName, isCare } from "./names";
import {
  type Batch,
  FLAG_APPROX,
  FLAG_PARTIAL,
  MAX_BODY_BYTES,
  type Reading,
  type Snapshot,
  ValidationError,
  parseBatch,
  parseReading,
  parseSnapshot,
} from "./validate";
import { type Heartbeat, contactStatements, parseHeartbeat } from "./contacts";

export interface Env {
  DB: D1Database;
  DEVICE_TOKEN: string;
  READ_TOKEN: string;
}

class HttpError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    readonly at?: string,
    readonly headers: Record<string, string> = {},
  ) {
    super(message);
  }
}

function json(body: unknown, status = 200, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json", "cache-control": "no-store", ...headers },
  });
}

function errorResponse(e: HttpError): Response {
  const body: Record<string, string> = { error: e.code, message: e.message };
  if (e.at !== undefined) body.at = e.at;
  return json(body, e.status, e.headers);
}

// Hashing both sides first makes the comparison independent of the token's
// length as well as its content.
async function tokenMatches(presented: string, expected: string): Promise<boolean> {
  const enc = new TextEncoder();
  const [a, b] = await Promise.all([
    crypto.subtle.digest("SHA-256", enc.encode(presented)),
    crypto.subtle.digest("SHA-256", enc.encode(expected)),
  ]);
  return crypto.subtle.timingSafeEqual(a, b);
}

async function requireToken(req: Request, expected: string | undefined): Promise<void> {
  if (!expected) throw new HttpError(500, "misconfigured", "token secret is not set");
  const header = req.headers.get("authorization") ?? "";
  const m = /^Bearer ([\x21-\x7e]{1,512})$/.exec(header);
  if (!m || !(await tokenMatches(m[1], expected))) {
    throw new HttpError(401, "unauthorized", "missing or invalid bearer token", undefined, {
      "www-authenticate": 'Bearer realm="coffee-log"',
    });
  }
}

async function readBody(req: Request): Promise<unknown> {
  const type = req.headers.get("content-type") ?? "";
  if (!/^application\/json\s*(;|$)/i.test(type)) {
    throw new HttpError(415, "unsupported_media_type", "content-type must be application/json");
  }
  const declared = req.headers.get("content-length");
  if (declared !== null && Number(declared) > MAX_BODY_BYTES) {
    throw new HttpError(413, "too_large", `body exceeds ${MAX_BODY_BYTES} bytes`);
  }
  if (!req.body) throw new HttpError(400, "bad_json", "empty body");

  const reader = req.body.getReader();
  const chunks: Uint8Array[] = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > MAX_BODY_BYTES) {
      await reader.cancel();
      throw new HttpError(413, "too_large", `body exceeds ${MAX_BODY_BYTES} bytes`);
    }
    chunks.push(value);
  }
  const bytes = new Uint8Array(size);
  let off = 0;
  for (const c of chunks) {
    bytes.set(c, off);
    off += c.byteLength;
  }

  let text: string;
  try {
    text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(bytes);
  } catch {
    throw new HttpError(400, "bad_json", "body is not valid UTF-8");
  }
  try {
    return JSON.parse(text);
  } catch {
    throw new HttpError(400, "bad_json", "body is not valid JSON");
  }
}

const CURSOR_SQL = `SELECT boot, clock, t, total, code FROM cursors WHERE machine = ?1`;

interface Cursor {
  boot: number;
  clock: number;
  t: number;
  total: number;
  code: number;
}

function cursorFields(row: Cursor | null | undefined): Partial<Cursor> {
  return row ? { boot: row.boot, clock: row.clock, t: row.t, total: row.total, code: row.code } : {};
}

const EVENT_COLS = `json_extract(value, '$.machine') AS machine, json_extract(value, '$.boot') AS boot,
  json_extract(value, '$.clock') AS clock, json_extract(value, '$.t') AS t,
  json_extract(value, '$.total') AS total, json_extract(value, '$.code') AS code`;

const INSERT_EVENTS = `INSERT OR IGNORE INTO events
  (machine, boot, clock, t, total, code, n, flags, volume_ml, strength, duration_s, strength_raw, strength2_raw, target_ml,
   at, exact, received_ms)
  SELECT ${EVENT_COLS}, json_extract(value, '$.n'), json_extract(value, '$.flags'),
    json_extract(value, '$.volume_ml'), json_extract(value, '$.strength'),
    json_extract(value, '$.duration_s'), json_extract(value, '$.strength_raw'),
    json_extract(value, '$.strength2_raw'), json_extract(value, '$.target_ml'),
    json_extract(value, '$.at'), json_extract(value, '$.exact'), ?2
  FROM json_each(?1)`;

// Fills in detail a stored row lacks when a duplicate carries it. A stored
// value is never overwritten, except that an exact `at` replaces an estimated
// one.
const REFINE_EVENTS = `UPDATE events SET
    volume_ml = COALESCE(events.volume_ml, x.volume_ml),
    strength = COALESCE(events.strength, x.strength),
    duration_s = COALESCE(events.duration_s, x.duration_s),
    strength_raw = COALESCE(events.strength_raw, x.strength_raw),
    strength2_raw = COALESCE(events.strength2_raw, x.strength2_raw),
    target_ml = COALESCE(events.target_ml, x.target_ml),
    at = CASE WHEN events.at IS NULL OR (events.exact = 0 AND x.exact = 1) THEN x.at ELSE events.at END,
    exact = CASE WHEN events.at IS NULL OR (events.exact = 0 AND x.exact = 1) THEN x.exact ELSE events.exact END
  FROM (SELECT ${EVENT_COLS}, json_extract(value, '$.volume_ml') AS volume_ml,
      json_extract(value, '$.strength') AS strength, json_extract(value, '$.duration_s') AS duration_s,
      json_extract(value, '$.strength_raw') AS strength_raw,
      json_extract(value, '$.strength2_raw') AS strength2_raw, json_extract(value, '$.target_ml') AS target_ml,
      json_extract(value, '$.at') AS at, json_extract(value, '$.exact') AS exact
    FROM json_each(?1)) AS x
  WHERE events.machine = x.machine AND events.boot = x.boot AND events.clock = x.clock
    AND events.t = x.t AND events.total = x.total AND events.code = x.code`;

const SET_CURSOR = `INSERT INTO cursors (machine, boot, clock, t, total, code, updated_ms)
  VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
  ON CONFLICT (machine) DO UPDATE SET boot = excluded.boot, clock = excluded.clock, t = excluded.t,
    total = excluded.total, code = excluded.code, updated_ms = excluded.updated_ms`;

const INSERT_SIGNALS = `INSERT OR IGNORE INTO signals
  (run, seq, boot, machine, at, kind, bit, active, status, received_ms)
  SELECT json_extract(value, '$.run'), json_extract(value, '$.seq'), json_extract(value, '$.boot'),
    json_extract(value, '$.machine'), json_extract(value, '$.at'), json_extract(value, '$.kind'),
    json_extract(value, '$.bit'), json_extract(value, '$.active'), json_extract(value, '$.status'), ?2
  FROM json_each(?1)`;

async function ingest(env: Env, batch: Batch): Promise<Response> {
  const now = Date.now();
  const stmts: D1PreparedStatement[] = [];
  const slots: Record<"events" | "signals" | "cursor", number> = { events: -1, signals: -1, cursor: -1 };

  if (batch.events.length > 0) {
    slots.events = stmts.length;
    stmts.push(env.DB.prepare(INSERT_EVENTS).bind(JSON.stringify(batch.events), now));
    const refined = batch.events.filter(
      (e) =>
        e.volume_ml !== null ||
        e.strength !== null ||
        e.duration_s !== null ||
        e.strength_raw !== null ||
        e.strength2_raw !== null ||
        e.target_ml !== null ||
        e.at !== null,
    );
    if (refined.length > 0) stmts.push(env.DB.prepare(REFINE_EVENTS).bind(JSON.stringify(refined)));
    const last = batch.events[batch.events.length - 1];
    stmts.push(
      env.DB.prepare(SET_CURSOR).bind(last.machine, last.boot, last.clock, last.t, last.total, last.code, now),
    );
  }
  if (batch.signals.length > 0) {
    slots.signals = stmts.length;
    stmts.push(env.DB.prepare(INSERT_SIGNALS).bind(JSON.stringify(batch.signals), now));
  }
  if (batch.machine !== null) {
    slots.cursor = stmts.length;
    stmts.push(env.DB.prepare(CURSOR_SQL).bind(batch.machine));
    stmts.push(...contactStatements(env.DB, batch.machine, now, null));
  }

  const results = await env.DB.batch(stmts);
  const changes = (slot: number) => (slot < 0 ? 0 : (results[slot].meta.changes ?? 0));
  const inserted = changes(slots.events) + changes(slots.signals);
  const duplicates = batch.events.length + batch.signals.length - inserted;
  const cursor = slots.cursor < 0 ? null : (results[slots.cursor].results[0] as Cursor | undefined);
  return json({ inserted, duplicates, ...cursorFields(cursor) });
}

async function readCursor(env: Env, machine: number, beat: Heartbeat | null): Promise<Response> {
  const cursor = env.DB.prepare(CURSOR_SQL).bind(machine);
  if (beat === null) return json(cursorFields(await cursor.first<Cursor>()));
  const [read] = await env.DB.batch<Cursor>([cursor, ...contactStatements(env.DB, machine, Date.now(), beat)]);
  return json(cursorFields(read.results[0]));
}

const INSERT_SNAPSHOT = `INSERT OR IGNORE INTO snapshots
  (machine, boot, clock, t, total, flags, at, counters, care, received_ms)
  VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)`;

const SET_SNAPSHOT_CURSOR = `INSERT INTO snapshot_cursors (machine, boot, clock, t, total, updated_ms)
  VALUES (?1, ?2, ?3, ?4, ?5, ?6)
  ON CONFLICT (machine) DO UPDATE SET boot = excluded.boot, clock = excluded.clock, t = excluded.t,
    total = excluded.total, updated_ms = excluded.updated_ms`;

async function ingestSnapshot(env: Env, s: Snapshot): Promise<Response> {
  const now = Date.now();
  const [stored] = await env.DB.batch([
    env.DB.prepare(INSERT_SNAPSHOT).bind(
      s.machine, s.boot, s.clock, s.t, s.total, s.flags, s.at,
      JSON.stringify(s.counters), s.care && JSON.stringify(s.care), now,
    ),
    env.DB.prepare(SET_SNAPSHOT_CURSOR).bind(s.machine, s.boot, s.clock, s.t, s.total, now),
  ]);
  const inserted = stored.meta.changes ?? 0;
  return json({ inserted, duplicates: 1 - inserted, boot: s.boot, clock: s.clock, t: s.t, total: s.total });
}

const INSERT_READING = `INSERT OR IGNORE INTO readings (run, seq, kind, machine, at, value, total, received_ms)
  SELECT ?1, ?2, json_extract(value, '$.kind'), ?3, ?4, json_extract(value, '$.value'), ?5, ?6
  FROM json_each(?7)`;

async function ingestReading(env: Env, r: Reading): Promise<Response> {
  const stored = await env.DB.prepare(INSERT_READING)
    .bind(r.run, r.seq, r.machine, r.at, r.total, Date.now(), JSON.stringify(r.values))
    .run();
  const inserted = stored.meta.changes ?? 0;
  return json({ inserted, duplicates: r.values.length - inserted });
}

function intParam(url: URL, name: string, min: number, max: number, fallback?: number): number {
  const raw = url.searchParams.get(name);
  if (raw === null) {
    if (fallback === undefined) throw new HttpError(400, "missing_field", `${name} is required`, name);
    return fallback;
  }
  if (!/^-?\d{1,10}$/.test(raw)) throw new HttpError(400, "bad_type", `${name} must be an integer`, name);
  const v = Number(raw);
  if (v < min || v > max) throw new HttpError(400, "out_of_range", `${name} must be in ${min}..${max}`, name);
  return v;
}

// at_s: unix seconds of an event, from the board's dating if sent, else the
// start of its minute when the record is wall-clock stamped and that fits the
// 32 bits of `at`, else NULL.
// sort_s orders the read views; undated rows sort by arrival.
const RESOLVED = `SELECT *, COALESCE(at_s, received_ms / 1000) AS sort_s FROM (
  SELECT *, COALESCE(at, CASE WHEN clock = 1 AND t <= 71582788 THEN t * 60 END) AS at_s FROM events)`;

interface EventDbRow {
  machine: number;
  boot: number;
  clock: number;
  t: number;
  total: number;
  code: number;
  n: number;
  flags: number;
  volume_ml: number | null;
  strength: number | null;
  duration_s: number | null;
  strength_raw: number | null;
  strength2_raw: number | null;
  target_ml: number | null;
  at: number | null;
  exact: number | null;
  received_ms: number;
  at_s: number | null;
}

function iso(seconds: number | null): string | null {
  return seconds === null ? null : new Date(seconds * 1000).toISOString();
}

async function listEvents(env: Env, url: URL): Promise<Response> {
  const limit = intParam(url, "limit", 1, 500, 50);
  const kind = url.searchParams.get("kind") ?? "all";
  const where: string[] = [];
  if (kind === "brew") where.push("code < 128");
  else if (kind === "care") where.push("code >= 128");
  else if (kind !== "all") throw new HttpError(400, "out_of_range", "kind must be brew, care or all", "kind");
  const binds: number[] = [limit];
  if (url.searchParams.has("machine")) {
    where.push("machine = ?2");
    binds.push(intParam(url, "machine", 0, 0xffff));
  }
  const sql = `SELECT * FROM (${RESOLVED}) ${where.length ? `WHERE ${where.join(" AND ")}` : ""}
    ORDER BY sort_s DESC, received_ms DESC LIMIT ?1`;
  const { results } = await env.DB.prepare(sql).bind(...binds).all<EventDbRow>();
  return json({
    events: results.map((r) => ({
      at: iso(r.at_s),
      exact: r.at_s === null ? null : r.exact === 1,
      received_at: iso(Math.floor(r.received_ms / 1000)),
      machine: r.machine,
      boot: r.boot,
      ...(r.clock === 0 ? { uptime_min: r.t } : {}),
      kind: isCare(r.code) ? "care" : "brew",
      code: r.code,
      name: codeName(r.code),
      n: r.n,
      approx: (r.flags & FLAG_APPROX) !== 0,
      partial: (r.flags & FLAG_PARTIAL) !== 0,
      total: r.total,
      volume_ml: r.volume_ml,
      strength_beans: r.strength === null ? null : r.strength / 2,
      duration_s: r.duration_s,
      strength_raw: r.strength_raw,
      strength2_raw: r.strength2_raw,
      target_ml: r.target_ml,
    })),
  });
}

async function daily(env: Env, url: URL): Promise<Response> {
  const days = intParam(url, "days", 1, 366, 30);
  const offset = intParam(url, "offset", -720, 840, 0);
  const nowLocalMin = Math.floor(Date.now() / 60_000) + offset;
  const firstDay = Math.floor(nowLocalMin / 1440) - (days - 1);
  const since = (firstDay * 1440 - offset) * 60;

  const [grouped, undated] = await env.DB.batch<{ day: string; code: number; n: number }>([
    env.DB.prepare(
      `SELECT date(at_s + ?2 * 60, 'unixepoch') AS day, code, SUM(n) AS n
       FROM (${RESOLVED}) WHERE at_s >= ?1 GROUP BY day, code ORDER BY day DESC, code`,
    ).bind(since, offset),
    env.DB.prepare(`SELECT COALESCE(SUM(n), 0) AS n FROM (${RESOLVED}) WHERE at_s IS NULL AND code < 128`),
  ]);

  const byDay = new Map<string, { day: string; brews: number; care: number; products: Record<string, number> }>();
  for (const r of grouped.results) {
    let d = byDay.get(r.day);
    if (!d) {
      d = { day: r.day, brews: 0, care: 0, products: {} };
      byDay.set(r.day, d);
    }
    if (isCare(r.code)) d.care += r.n;
    else d.brews += r.n;
    d.products[codeName(r.code)] = (d.products[codeName(r.code)] ?? 0) + r.n;
  }
  return json({
    offset_min: offset,
    days: [...byDay.values()],
    undated_brews: (undated.results[0] as unknown as { n: number }).n,
  });
}

interface SignalDbRow {
  run: number;
  seq: number;
  boot: number;
  machine: number | null;
  at: number | null;
  kind: string;
  bit: number | null;
  active: number | null;
  status: string | null;
  received_ms: number;
}

async function listSignals(env: Env, url: URL): Promise<Response> {
  const limit = intParam(url, "limit", 1, 500, 50);
  const { results } = await env.DB.prepare(
    `SELECT * FROM signals ORDER BY received_ms DESC, seq DESC LIMIT ?1`,
  )
    .bind(limit)
    .all<SignalDbRow>();
  return json({
    signals: results.map((r) => ({
      at: iso(r.at),
      received_at: iso(Math.floor(r.received_ms / 1000)),
      boot: r.boot,
      run: r.run,
      seq: r.seq,
      machine: r.machine,
      ...(r.kind === "alert"
        ? { alert: r.bit, name: alertName(r.bit as number), on: r.active === 1 }
        : { status: r.status }),
    })),
  });
}

type Handler = (req: Request, env: Env, url: URL) => Promise<Response>;

const ROUTES: Record<string, Partial<Record<string, Handler>>> = {
  "/v1/events": {
    POST: async (req, env) => {
      await requireToken(req, env.DEVICE_TOKEN);
      const body = await readBody(req);
      return ingest(env, parseBatch(body));
    },
    GET: async (req, env, url) => {
      await requireToken(req, env.READ_TOKEN);
      return listEvents(env, url);
    },
  },
  "/v1/cursor": {
    GET: async (req, env, url) => {
      await requireToken(req, env.DEVICE_TOKEN);
      return readCursor(env, intParam(url, "machine", 0, 0xffff), parseHeartbeat(url.searchParams));
    },
  },
  "/v1/snapshots": {
    POST: async (req, env) => {
      await requireToken(req, env.DEVICE_TOKEN);
      return ingestSnapshot(env, parseSnapshot(await readBody(req)));
    },
  },
  "/v1/snapshots/cursor": {
    GET: async (req, env, url) => {
      await requireToken(req, env.DEVICE_TOKEN);
      const machine = intParam(url, "machine", 0, 0xffff);
      const row = await env.DB.prepare(`SELECT boot, clock, t, total FROM snapshot_cursors WHERE machine = ?1`)
        .bind(machine)
        .first();
      return json(row ?? {});
    },
  },
  "/v1/readings": {
    POST: async (req, env) => {
      await requireToken(req, env.DEVICE_TOKEN);
      return ingestReading(env, parseReading(await readBody(req)));
    },
  },
  "/v1/daily": {
    GET: async (req, env, url) => {
      await requireToken(req, env.READ_TOKEN);
      return daily(env, url);
    },
  },
  "/v1/signals": {
    GET: async (req, env, url) => {
      await requireToken(req, env.READ_TOKEN);
      return listSignals(env, url);
    },
  },
};

export default {
  async fetch(req: Request, env: Env): Promise<Response> {
    const url = new URL(req.url);
    try {
      const route = ROUTES[url.pathname];
      if (!route) throw new HttpError(404, "not_found", "no such endpoint");
      const handler = route[req.method];
      if (!handler) {
        throw new HttpError(405, "method_not_allowed", `use ${Object.keys(route).join(" or ")}`, undefined, {
          allow: Object.keys(route).join(", "),
        });
      }
      return await handler(req, env, url);
    } catch (e) {
      if (e instanceof HttpError) return errorResponse(e);
      if (e instanceof ValidationError) return errorResponse(new HttpError(400, e.code, e.message, e.at));
      console.error("unhandled", e);
      return errorResponse(new HttpError(503, "unavailable", "storage or internal error; retry later"));
    }
  },
} satisfies ExportedHandler<Env>;
