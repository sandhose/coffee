// The requests of tools/push-fixtures, which the firmware's own code wrote,
// against the Worker. The answers are committed as fixtures/responses.jsonl,
// which that crate's tests feed to the firmware's response parser.

import { env, exports } from "cloudflare:workers";
import { beforeAll, describe, expect, it } from "vitest";
import worker from "../src/index";
import { BATCH_KEYS, EVENT_KEYS, READING_KEYS, SIGNAL_KEYS, SNAPSHOT_KEYS, WEAR_KINDS } from "../src/validate";
import requestLines from "./fixtures/requests.jsonl?raw";
import wireKeysJson from "./fixtures/wire-keys.json?raw";

interface Sent {
  name: string;
  method: string;
  path: string;
  headers: Record<string, string>;
  body: string | null;
}

interface WireKey {
  name: string;
  optional: boolean;
  stored: string | null;
  migration: string | null;
}

type Row = Record<string, unknown>;

const requests = requestLines
  .trimEnd()
  .split("\n")
  .map((line) => JSON.parse(line) as Sent);
const wireKeys = JSON.parse(wireKeysJson) as Record<"batch" | "event" | "signal" | "snapshot" | "reading" | "wear" | "heartbeat", WireKey[]>;

/** Sends a fixture request, or a variation of it. */
function send(name: string, over: Partial<Sent> = {}, brokenEnv?: Partial<typeof env>): Promise<Response> {
  const found = requests.find((r) => r.name === name);
  if (!found) throw new Error(`no request fixture named ${name}`);
  const { method, path, headers, body } = { ...found, ...over };
  // The runtime sets both of these itself.
  const { host, "content-length": _, ...rest } = headers;
  const request = new Request(`https://${host}${path}`, { method, headers: rest, body });
  return brokenEnv ? worker.fetch(request, { ...env, ...brokenEnv }) : exports.default.fetch(request);
}

async function get(path: string): Promise<Row[]> {
  const request = new Request(`https://coffee-log.test${path}`, { headers: { authorization: "Bearer test-read-token" } });
  const body = (await (await exports.default.fetch(request)).json()) as Record<string, Row[]>;
  return Object.values(body)[0];
}

const TABLES = ["events", "signals", "snapshots", "readings", "board_runs", "cursors", "snapshot_cursors"];

/** Everything the requests stored, without the time of the last request. */
async function stored(): Promise<Record<string, Row[]>> {
  const read = async (table: string) => {
    const { results } = await env.DB.prepare(`SELECT * FROM ${table}`).all<Row>();
    for (const row of results) {
      delete row.updated_ms;
    }
    return [table, results];
  };
  return Object.fromEntries(await Promise.all(TABLES.map(read)));
}

const captured: string[] = [];

/** Adds an answer to the captured ones, and returns its status. */
async function capture(request: string, situation: string, response: Response): Promise<number> {
  const headers = Object.fromEntries(response.headers);
  captured.push(JSON.stringify({ request, situation, status: response.status, headers, body: await response.text() }));
  return response.status;
}

const statuses: Record<"first" | "replay", Record<string, number>> = { first: {}, replay: {} };
let afterFirst: Record<string, Row[]>;
let afterReplay: Record<string, Row[]>;

beforeAll(async () => {
  for (const { name } of requests) statuses.first[name] = await capture(name, "first", await send(name));
  afterFirst = await stored();
  for (const { name } of requests) statuses.replay[name] = await capture(name, "replay", await send(name));
  afterReplay = await stored();
});

const posted = (path: string): Row[] =>
  requests.filter((r) => r.path === path && r.body !== null).map((r) => JSON.parse(r.body as string) as Row);
const batches = posted("/v1/events") as { machine?: number; events?: Row[]; signals?: Row[] }[];
const sentEvents = batches.flatMap((b) => (b.events ?? []).map((e): Row => ({ machine: b.machine, ...e })));
const sentSignals = batches.flatMap((b) => (b.signals ?? []).map((s): Row => ({ machine: b.machine ?? null, ...s })));

const iso = (seconds: unknown) => (seconds === undefined ? null : new Date((seconds as number) * 1000).toISOString());
const by = (...keys: string[]) => (a: Row, b: Row) => {
  const key = keys.find((k) => a[k] !== b[k]);
  return key === undefined ? 0 : (a[key] as number) - (b[key] as number);
};

describe("requests of the firmware", () => {
  it.each(requests.map((r) => r.name))("accepts %s, and its replay", (name) => {
    expect(statuses.first[name]).toBe(200);
    expect(statuses.replay[name]).toBe(200);
  });

  it("stores each item once", () => {
    expect(afterFirst.events).toHaveLength(sentEvents.length);
    expect(afterFirst.signals).toHaveLength(sentSignals.length);
    expect(afterFirst.snapshots).toHaveLength(posted("/v1/snapshots").length);
    expect(afterReplay).toEqual(afterFirst);
  });

  it("reads events back as they were sent", async () => {
    const order = by("machine", "boot", "total", "code");
    const read = await get("/v1/events?limit=500");
    const expected = sentEvents.map((e) => ({
      at: iso(e.at),
      exact: e.exact ?? null,
      machine: e.machine,
      boot: e.boot,
      ...((e.flags as number) & 1 ? {} : { uptime_min: e.t }),
      kind: (e.code as number) < 0x80 ? "brew" : "care",
      code: e.code,
      n: e.n,
      approx: ((e.flags as number) & 8) !== 0,
      partial: ((e.flags as number) & 32) !== 0,
      total: e.total,
      volume_ml: e.ml ?? null,
      strength_beans: e.strength === undefined ? null : (e.strength as number) / 2,
      duration_s: e.dur ?? null,
      strength_raw: e.raw ?? null,
      strength2_raw: e.raw2 ?? null,
      target_ml: e.target ?? null,
    }));
    const facts = read.map(({ received_at, name, ...rest }) => rest);
    expect(facts.sort(order)).toEqual(expected.sort(order));
  });

  it("reads signals back as they were sent", async () => {
    const order = by("run", "seq");
    const read = await get("/v1/signals?limit=500");
    const facts = read.map(({ received_at, name, ...rest }) => rest);
    const expected = sentSignals.map(({ at, ...rest }) => ({ at: iso(at), ...rest }));
    expect(facts.sort(order)).toEqual(expected.sort(order));
  });

  it("stores snapshots as they were sent", () => {
    const order = by("machine", "boot", "t");
    const read = afterFirst.snapshots.map(({ received_ms, clock, ...row }) => {
      expect(clock).toBe((row.flags as number) & 1);
      return { ...row, counters: JSON.parse(row.counters as string), care: JSON.parse(row.care as string) };
    });
    const expected = posted("/v1/snapshots").map((s) => ({ at: null, care: null, ...s }));
    expect(read.sort(order)).toEqual(expected.sort(order));
  });

  it("stores a row per value of a reading", () => {
    const order = (a: Row, b: Row) => by("run", "seq")(a, b) || (a.kind as string).localeCompare(b.kind as string);
    const read = afterFirst.readings.map(({ received_ms, ...row }) => row);
    const expected = posted("/v1/readings").flatMap(({ wear, ...r }) =>
      Object.entries(wear as Row).map(([kind, value]): Row => ({ at: null, ...r, kind, value })),
    );
    expect(read.sort(order)).toEqual(expected.sort(order));
  });

  it("keeps every fact of a heartbeat", async () => {
    const beats = requests
      .map((r) => new URL(r.path, "https://coffee-log.test").searchParams)
      .filter((query) => query.has("run"));
    expect(beats.length).toBeGreaterThan(0);
    for (const beat of beats) {
      await env.DB.batch([env.DB.prepare("DELETE FROM contacts"), env.DB.prepare("DELETE FROM board_runs")]);
      const now = Date.now();
      const path = `/v1/cursor?${beat}`;
      expect((await send("heartbeat", { path })).status).toBe(200);
      const number = (name: string) => (beat.has(name) ? Number(beat.get(name)) : null);
      const facts = ["machine", "run", "heap", "heap_min", "stack_min", "rssi"];
      expect(await env.DB.prepare(`SELECT ${facts.join(", ")} FROM contacts`).all()).toMatchObject({
        results: [Object.fromEntries(facts.map((name) => [name, number(name)]))],
      });
      const run = await env.DB.prepare("SELECT * FROM board_runs").first<Row>();
      expect(run).toMatchObject({ run: number("run"), boot: number("boot"), fw: beat.get("fw") });
      const started = now - (number("up") as number) * 1000;
      expect(run?.started_ms).toBeGreaterThanOrEqual(started);
      expect(run?.started_ms).toBeLessThan(started + 60_000);
    }
  });
});

describe("keys of the wire format", () => {
  const names = (table: keyof typeof wireKeys) => wireKeys[table].map((k) => k.name).sort();

  it("are the ones the validator accepts", () => {
    expect(names("batch")).toEqual([...BATCH_KEYS].sort());
    expect(names("event")).toEqual([...EVENT_KEYS].sort());
    expect(names("signal")).toEqual([...SIGNAL_KEYS].sort());
    expect(names("snapshot")).toEqual([...SNAPSHOT_KEYS].sort());
    expect(names("reading")).toEqual([...READING_KEYS].sort());
    expect(names("wear")).toEqual([...WEAR_KINDS].sort());
  });

  const columns = Object.entries(wireKeys).flatMap(([table, keys]) =>
    keys.flatMap((k) => (k.stored === null ? [] : [{ key: `${table}.${k.name}`, ...k }])),
  );
  it.each(columns)("$key has its column", async ({ stored, migration }) => {
    const [table, column] = (stored as string).split(".");
    const { results } = await env.DB.prepare("SELECT name FROM pragma_table_info(?1)").bind(table).all<{ name: string }>();
    expect(results.map((c) => c.name)).toContain(column);
    const found = env.TEST_MIGRATIONS.find((m) => m.name === `${migration}.sql`);
    expect(found?.queries.join("\n")).toMatch(new RegExp(`\\b${table}\\b[^]*\\b${column}\\b`));
  });
});

// Every status the firmware tells apart, on each endpoint it calls.
describe("answers the firmware has to understand", () => {
  const ENDPOINTS = ["brew", "snapshot", "reading-1", "heartbeat", "cursor-after", "snapshot-cursor-after"];
  const POSTS = ["brew", "snapshot", "reading-1"];
  const original = (name: string) => requests.find((r) => r.name === name) as Sent;

  it("refuses a key it does not know", async () => {
    for (const name of POSTS) {
      const body = (original(name).body as string).replace("{", '{"later":1,');
      expect(await capture(name, "unknown-key", await send(name, { body }))).toBe(400);
    }
  });

  // The firmware reads `at` and `error` to find the item, or to leave a key out.
  it("names the item it refuses a batch for", async () => {
    const spoiled = async (situation: string, list: "events" | "signals", index: number, over: Row) => {
      const batch = JSON.parse(original("largest").body as string) as Record<typeof list, Row[]>;
      Object.assign(batch[list][index], over);
      const response = await send("largest", { body: JSON.stringify(batch) });
      const { error, at } = (await response.clone().json()) as Row;
      expect(await capture("largest", situation, response)).toBe(400);
      return { error, at };
    };
    expect(await spoiled("bad-event", "events", 3, { raw: 255 })).toEqual({ error: "out_of_range", at: "events[3].raw" });
    expect(await spoiled("bad-signal", "signals", 1, { run: -1 })).toEqual({ error: "out_of_range", at: "signals[1].run" });
    expect(await spoiled("unknown-event-key", "events", 3, { later: 1 })).toEqual({ error: "unknown_field", at: "events[3].later" });
  });

  it("refuses a wrong token, path, method and type", async () => {
    for (const name of ENDPOINTS) {
      const { path, headers, method } = original(name);
      const authorization = "Bearer another-token";
      expect(await capture(name, "wrong-token", await send(name, { headers: { ...headers, authorization } }))).toBe(401);
      expect(await capture(name, "wrong-path", await send(name, { path: `/old${path}` }))).toBe(404);
      const swapped = method === "GET" ? "DELETE" : "PUT";
      expect(await capture(name, "wrong-method", await send(name, { method: swapped }))).toBe(405);
    }
    for (const name of POSTS) {
      const headers = { ...original(name).headers, "content-type": "text/plain" };
      expect(await capture(name, "wrong-type", await send(name, { headers }))).toBe(415);
    }
  });

  it("refuses a body that is too long", async () => {
    for (const name of POSTS) {
      const body = original(name).body + " ".repeat(65_536);
      expect(await capture(name, "too-large", await send(name, { body }))).toBe(413);
    }
  });

  it("reports its own failures as such", async () => {
    const DB = {
      prepare: () => {
        throw new Error("the database is down");
      },
    } as unknown as D1Database;
    for (const name of ENDPOINTS) {
      expect(await capture(name, "database-down", await send(name, {}, { DB }))).toBe(503);
      expect(await capture(name, "no-secret", await send(name, {}, { DEVICE_TOKEN: "" }))).toBe(500);
    }
  });

  it("gives the captured answers", async () => {
    await expect(captured.join("\n") + "\n").toMatchFileSnapshot("./fixtures/responses.jsonl");
  });
});
