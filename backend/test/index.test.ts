import { env, exports } from "cloudflare:workers";
import { beforeEach, describe, expect, it } from "vitest";
import { contactStatements } from "../src/contacts";

const DEVICE = "Bearer test-device-token";
const READ = "Bearer test-read-token";
const BASE = "https://coffee-log.test";

// 2026-12-06T10:00Z in unix minutes.
const T0 = 29_942_520;
const TIME_VALID = 1;
const APPROX = 8;
const PARTIAL = 32;

function post(body: unknown, init: { auth?: string | null; type?: string; raw?: string; path?: string } = {}) {
  const headers: Record<string, string> = { "content-type": init.type ?? "application/json" };
  const auth = init.auth === undefined ? DEVICE : init.auth;
  if (auth !== null) headers.authorization = auth;
  return exports.default.fetch(
    new Request(`${BASE}${init.path ?? "/v1/events"}`, {
      method: "POST",
      headers,
      body: init.raw ?? JSON.stringify(body),
    }),
  );
}

function get(path: string, auth: string | null = READ) {
  return exports.default.fetch(
    new Request(`${BASE}${path}`, { headers: auth === null ? {} : { authorization: auth } }),
  );
}

const brew = (over: Record<string, unknown> = {}) => ({
  boot: 812,
  flags: TIME_VALID,
  t: T0,
  total: 10_234,
  code: 3,
  n: 1,
  ...over,
});

beforeEach(async () => {
  await env.DB.batch([
    env.DB.prepare("DELETE FROM events"),
    env.DB.prepare("DELETE FROM signals"),
    env.DB.prepare("DELETE FROM cursors"),
    env.DB.prepare("DELETE FROM contacts"),
    env.DB.prepare("DELETE FROM outages"),
    env.DB.prepare("DELETE FROM board_runs"),
    env.DB.prepare("DELETE FROM board_samples"),
    env.DB.prepare("DELETE FROM snapshots"),
    env.DB.prepare("DELETE FROM snapshot_cursors"),
    env.DB.prepare("DELETE FROM readings"),
  ]);
});

describe("auth", () => {
  it("rejects a POST without a token", async () => {
    const res = await post({ machine: 1, events: [brew()] }, { auth: null });
    expect(res.status).toBe(401);
    expect(res.headers.get("www-authenticate")).toMatch(/^Bearer/);
    expect(await res.json()).toMatchObject({ error: "unauthorized" });
  });

  it("rejects a wrong token, including one of a different length", async () => {
    for (const auth of ["Bearer nope", "Bearer test-device-tokenX", "Basic abc", "Bearer "]) {
      expect((await post({ machine: 1, events: [brew()] }, { auth })).status).toBe(401);
    }
  });

  it("keeps the device and read tokens apart", async () => {
    expect((await post({ machine: 1, events: [brew()] }, { auth: READ })).status).toBe(401);
    expect((await get("/v1/events", DEVICE)).status).toBe(401);
    expect((await get("/v1/cursor?machine=1", READ)).status).toBe(401);
    expect((await get("/v1/cursor?machine=1", DEVICE)).status).toBe(200);
  });

  it("authenticates before reading the body", async () => {
    const res = await post(null, { auth: null, raw: "x".repeat(70_000) });
    expect(res.status).toBe(401);
  });
});

const signal = (over: Record<string, unknown> = {}) => ({
  run: 0xdeadbeef,
  seq: 0,
  boot: 17,
  status: "booting",
  ...over,
});

describe("ingest", () => {
  it("accepts a batch and returns the last event as the cursor", async () => {
    const res = await post({
      machine: 4660,
      events: [brew(), brew({ t: T0 + 3, total: 10_235, code: 2 }), brew({ t: T0 + 3, code: 0x80 })],
    });
    expect(res.status).toBe(200);
    expect(await res.text()).toBe(
      `{"inserted":3,"duplicates":0,"boot":812,"clock":1,"t":${T0 + 3},"total":10234,"code":128}`,
    );
  });

  it("ignores a duplicate and keeps the first copy", async () => {
    await post({ machine: 4660, events: [brew({ n: 1 })] });
    const res = await post({ machine: 4660, events: [brew({ n: 2 }), brew({ t: T0 + 1, total: 10_235 })] });
    expect(await res.json()).toEqual({
      inserted: 1,
      duplicates: 1,
      boot: 812,
      clock: 1,
      t: T0 + 1,
      total: 10_235,
      code: 3,
    });
    const row = await env.DB.prepare("SELECT n FROM events WHERE t = ?").bind(T0).first<{ n: number }>();
    expect(row?.n).toBe(1);
  });

  it("counts a repeat inside one batch as a duplicate", async () => {
    const res = await post({ machine: 1, events: [brew(), brew()] });
    expect(await res.json()).toMatchObject({ inserted: 1, duplicates: 1 });
  });

  it("moves the cursor to the last event sent, whatever its stamp, even if it was a duplicate", async () => {
    await post({ machine: 1, events: [brew({ boot: 17, t: T0 + 500 })] });
    // A power cycle restarts the boot counter, so the next record has a lower
    // boot id and an uptime stamp.
    const res = await post({ machine: 1, events: [brew({ boot: 1, flags: 0, t: 2, total: 10_300 })] });
    expect(await res.json()).toMatchObject({ boot: 1, clock: 0, t: 2, total: 10_300, code: 3 });
    const dup = await post({ machine: 1, events: [brew({ boot: 17, t: T0 + 500 })] });
    expect(await dup.json()).toMatchObject({ inserted: 0, duplicates: 1, boot: 17, clock: 1, t: T0 + 500 });
    expect(await (await get("/v1/cursor?machine=1", DEVICE)).json()).toEqual({
      boot: 17,
      clock: 1,
      t: T0 + 500,
      total: 10_234,
      code: 3,
    });
  });

  it("leaves the cursor alone on a rejected batch or a signals-only batch", async () => {
    await post({ machine: 1, events: [brew()] });
    expect((await post({ machine: 1, events: [brew({ t: T0 + 9 }), brew({ code: 0 })] })).status).toBe(400);
    const res = await post({ machine: 1, signals: [signal()] });
    expect(await res.json()).toEqual({ inserted: 1, duplicates: 0, boot: 812, clock: 1, t: T0, total: 10_234, code: 3 });
  });

  it("keeps cursors per machine", async () => {
    await post({ machine: 1, events: [brew({ t: T0 + 50 })] });
    await post({ machine: 2, events: [brew()] });
    expect(await (await get("/v1/cursor?machine=2", DEVICE)).json()).toMatchObject({ t: T0 });
    expect(await (await get("/v1/cursor?machine=3", DEVICE)).json()).toEqual({});
  });

  it("dedupes a live push and its replay into one row", async () => {
    const live = brew({ ml: 115, strength: 16, dur: 31, at: T0 * 60 + 42, exact: true });
    await post({ machine: 7, events: [live] });
    expect(await (await post({ machine: 7, events: [live] })).json()).toMatchObject({
      inserted: 0,
      duplicates: 1,
    });
    const rows = await env.DB.prepare("SELECT duration_s, volume_ml, at, exact FROM events").all();
    expect(rows.results).toEqual([{ duration_s: 31, volume_ml: 115, at: T0 * 60 + 42, exact: 1 }]);
  });

  it("fills in detail a stored row lacks", async () => {
    await post({ machine: 7, events: [brew()] });
    const res = await post({ machine: 7, events: [brew({ ml: 115, dur: 31, at: T0 * 60 + 42, exact: true })] });
    expect(await res.json()).toMatchObject({ inserted: 0, duplicates: 1 });
    const rows = await env.DB.prepare("SELECT duration_s, volume_ml, at, exact FROM events").all();
    expect(rows.results).toEqual([{ duration_s: 31, volume_ml: 115, at: T0 * 60 + 42, exact: 1 }]);
  });

  it("stores the recipe fields apart from the strength, and fills them in", async () => {
    const pair = brew({ code: 0x13, ml: 200, raw: 0x80 });
    await post({ machine: 7, events: [pair] });
    // A stored value stays; the missing one is filled.
    await post({ machine: 7, events: [{ ...pair, raw: 0x90, raw2: 0x80, target: 100 }] });
    const row = await env.DB.prepare("SELECT strength, strength_raw, strength2_raw, target_ml FROM events").first();
    expect(row).toEqual({ strength: null, strength_raw: 0x80, strength2_raw: 0x80, target_ml: 100 });
  });

  it("lets an exact dating replace an estimate, and nothing replace an exact one", async () => {
    const up = brew({ flags: 0, t: 30 });
    const at = async () => env.DB.prepare("SELECT at, exact FROM events").first();
    await post({ machine: 7, events: [{ ...up, at: T0 * 60, exact: false }] });
    await post({ machine: 7, events: [{ ...up, at: T0 * 60 + 60, exact: false }] });
    expect(await at()).toEqual({ at: T0 * 60, exact: 0 });
    await post({ machine: 7, events: [{ ...up, at: T0 * 60 + 17, exact: true }] });
    expect(await at()).toEqual({ at: T0 * 60 + 17, exact: 1 });
    await post({ machine: 7, events: [{ ...up, at: T0 * 60 + 99, exact: true }] });
    await post({ machine: 7, events: [{ ...up, at: T0 * 60 + 5, exact: false }] });
    expect(await at()).toEqual({ at: T0 * 60 + 17, exact: 1 });
  });

  it("accepts a dating far ahead of the server clock", async () => {
    const future = Math.floor(Date.now() / 1000) + 30 * 86_400;
    const res = await post({ machine: 1, events: [brew({ t: Math.floor(future / 60), at: future, exact: true })] });
    expect(await res.json()).toMatchObject({ inserted: 1 });
  });

  it("keeps uptime and unix stamps with the same number apart", async () => {
    const res = await post({
      machine: 1,
      events: [brew({ flags: 0, t: 30 }), brew({ flags: TIME_VALID, t: T0 }), brew({ flags: 0, t: 30, boot: 813 })],
    });
    expect(await res.json()).toMatchObject({ inserted: 3, boot: 813, clock: 0, t: 30 });
  });

  it("accepts signals alone and keys them by run and sequence", async () => {
    const res = await post({
      signals: [signal(), signal({ seq: 1, at: T0 * 60 + 5, alert: 1, on: true, status: undefined })],
    });
    expect(await res.text()).toBe('{"inserted":2,"duplicates":0}');
    const again = await post({ signals: [signal({ seq: 1, status: "connected" })] });
    expect(await again.json()).toEqual({ inserted: 0, duplicates: 1 });
    // Same boot id and sequence after a power cycle, different run.
    const rebooted = await post({ signals: [signal({ run: 1 })] });
    expect(await rebooted.json()).toEqual({ inserted: 1, duplicates: 0 });
  });
});

describe("validation", () => {
  const cases: [string, unknown, string, string?][] = [
    ["not an object", [1], "bad_type"],
    ["empty batch", { machine: 1 }, "empty_batch"],
    ["unknown top-level field", { machine: 1, events: [brew()], extra: 1 }, "unknown_field", "extra"],
    ["events without machine", { events: [brew()] }, "missing_field", "machine"],
    ["machine out of range", { machine: 65_536, events: [brew()] }, "out_of_range", "machine"],
    ["missing total", { machine: 1, events: [{ ...brew(), total: undefined }] }, "missing_field", "events[0].total"],
    ["string number", { machine: 1, events: [brew({ t: "1" })] }, "bad_type", "events[0].t"],
    ["fractional", { machine: 1, events: [brew({ total: 1.5 })] }, "bad_type", "events[0].total"],
    ["code 0 is the machine total", { machine: 1, events: [brew({ code: 0 })] }, "out_of_range", "events[0].code"],
    ["n zero", { machine: 1, events: [brew({ n: 0 })] }, "out_of_range", "events[0].n"],
    ["volume sentinel", { machine: 1, events: [brew({ ml: 65_535 })] }, "out_of_range", "events[0].ml"],
    ["strength sentinel", { machine: 1, events: [brew({ strength: 255 })] }, "out_of_range", "events[0].strength"],
    ["raw strength sentinel", { machine: 1, events: [brew({ raw: 255 })] }, "out_of_range", "events[0].raw"],
    ["target sentinel", { machine: 1, events: [brew({ target: 65_535 })] }, "out_of_range", "events[0].target"],
    ["raw strength as text", { machine: 1, events: [brew({ raw: "0x80" })] }, "bad_type", "events[0].raw"],
    ["unix stamp before 2024", { machine: 1, events: [brew({ t: 1000 })] }, "out_of_range", "events[0].t"],
    ["unknown event field", { machine: 1, events: [brew({ x: 1 })] }, "unknown_field", "events[0].x"],
    ["too many events", { machine: 1, events: Array.from({ length: 257 }, () => brew()) }, "too_many", "events"],
    ["live-only sec field", { machine: 1, events: [brew({ sec: 5 })] }, "unknown_field", "events[0].sec"],
    ["at without exact", { machine: 1, events: [brew({ at: T0 * 60 })] }, "bad_dating", "events[0]"],
    ["exact without at", { machine: 1, events: [brew({ exact: true })] }, "bad_dating", "events[0]"],
    ["exact as a number", { machine: 1, events: [brew({ at: T0 * 60, exact: 1 })] }, "bad_type", "events[0].exact"],
    ["at before 2024", { machine: 1, events: [brew({ at: 1000, exact: true })] }, "out_of_range", "events[0].at"],
    ["anchors", { anchors: [{ boot: 1, up: 1, unix: T0 }] }, "unknown_field", "anchors"],
    ["signal with both", { signals: [signal({ alert: 1, on: true })] }, "bad_signal", "signals[0]"],
    ["signal without run", { signals: [signal({ run: undefined })] }, "missing_field", "signals[0].run"],
    ["signal with a record stamp", { signals: [signal({ t: 1 })] }, "unknown_field", "signals[0].t"],
    ["alert without on", { signals: [signal({ status: undefined, alert: 1 })] }, "bad_type", "signals[0].on"],
    ["bad status", { signals: [signal({ status: "Wi-Fi" })] }, "bad_type", "signals[0].status"],
    ["alert bit 64", { signals: [signal({ status: undefined, alert: 64, on: true })] }, "out_of_range", "signals[0].alert"],
  ];

  for (const [name, body, code, at] of cases) {
    it(`rejects ${name} with 400 ${code}`, async () => {
      const res = await post(body);
      expect(res.status).toBe(400);
      const err = (await res.json()) as { error: string; at?: string };
      expect(err.error).toBe(code);
      if (at !== undefined) expect(err.at).toBe(at);
    });
  }

  it("stores nothing from a batch that fails validation", async () => {
    await post({ machine: 1, events: [brew(), brew({ code: 0 })] });
    expect(await env.DB.prepare("SELECT COUNT(*) AS c FROM events").first("c")).toBe(0);
  });

  it("rejects malformed JSON", async () => {
    const res = await post(null, { raw: '{"machine":1,' });
    expect(res.status).toBe(400);
    expect(await res.json()).toMatchObject({ error: "bad_json" });
  });

  it("rejects a wrong content type with 415", async () => {
    expect((await post({ machine: 1, events: [brew()] }, { type: "text/plain" })).status).toBe(415);
  });

  it("rejects an oversized body with 413", async () => {
    const res = await post(null, { raw: `{"machine":1,"events":[],"pad":"${"x".repeat(70_000)}"}` });
    expect(res.status).toBe(413);
  });

  it("answers unknown paths with 404 and wrong methods with 405", async () => {
    expect((await get("/nope")).status).toBe(404);
    const res = await exports.default.fetch(new Request(`${BASE}/v1/cursor`, { method: "DELETE" }));
    expect(res.status).toBe(405);
    expect(res.headers.get("allow")).toBe("GET");
  });

  it("requires a machine on the cursor endpoint", async () => {
    expect((await get("/v1/cursor", DEVICE)).status).toBe(400);
    expect((await get("/v1/cursor?machine=abc", DEVICE)).status).toBe(400);
  });
});

describe("read endpoints", () => {
  it("lists recent events newest first with names and dating", async () => {
    await post({
      machine: 1,
      events: [
        brew({ flags: TIME_VALID | PARTIAL, ml: 115, strength: 16, dur: 31, raw: 3, raw2: 5, target: 100, at: T0 * 60 + 42, exact: true }),
        brew({ t: T0 + 5, code: 0x82, flags: TIME_VALID | APPROX }),
        brew({ boot: 3, flags: 0, t: 7, total: 1, at: T0 * 60 + 120, exact: false }),
        brew({ boot: 4, flags: 0, t: 7, total: 2 }),
      ],
    });
    const body = (await (await get("/v1/events?limit=10")).json()) as { events: Record<string, unknown>[] };
    expect(body.events.map((e) => [e.boot, e.at, e.exact])).toEqual([
      [4, null, null],
      [812, new Date((T0 + 5) * 60_000).toISOString(), false],
      [3, new Date((T0 + 2) * 60_000).toISOString(), false],
      [812, new Date(T0 * 60_000 + 42_000).toISOString(), true],
    ]);
    expect(body.events[0]).toMatchObject({ uptime_min: 7 });
    expect(body.events[1]).toMatchObject({
      kind: "care",
      name: "descaling",
      approx: true,
      partial: false,
      strength_raw: null,
      strength2_raw: null,
      target_ml: null,
    });
    expect(body.events[3]).toMatchObject({
      kind: "brew",
      name: "Coffee",
      volume_ml: 115,
      strength_beans: 8,
      duration_s: 31,
      partial: true,
      strength_raw: 3,
      strength2_raw: 5,
      target_ml: 100,
    });
    const brews = (await (await get("/v1/events?kind=care")).json()) as { events: unknown[] };
    expect(brews.events).toHaveLength(1);
  });

  it("counts brews per day in the requested offset", async () => {
    const now = Math.floor(Date.now() / 60_000);
    await post({
      machine: 1,
      events: [
        brew({ t: now - 1, code: 3 }),
        brew({ t: now - 2, code: 3, total: 1 }),
        brew({ t: now - 3, code: 2, n: 2, total: 2 }),
        brew({ t: now - 4, code: 0x80, total: 3 }),
        brew({ boot: 99, flags: 0, t: 1, total: 4 }),
        brew({ boot: 99, flags: 0, t: 2, total: 5, at: (now - 5) * 60, exact: false }),
      ],
    });
    const body = (await (await get("/v1/daily?days=2&offset=60")).json()) as {
      days: { brews: number; care: number; products: Record<string, number> }[];
      undated_brews: number;
    };
    expect(body.days.reduce((s, d) => s + d.brews, 0)).toBe(5);
    expect(body.days.reduce((s, d) => s + d.care, 0)).toBe(1);
    expect(body.undated_brews).toBe(1);
  });

  it("lists signals with alert names", async () => {
    await post({ machine: 4660, signals: [signal({ seq: 3, at: T0 * 60, status: undefined, alert: 33, on: true })] });
    const body = (await (await get("/v1/signals")).json()) as { signals: Record<string, unknown>[] };
    expect(body.signals).toHaveLength(1);
    expect(body.signals[0]).toMatchObject({
      at: new Date(T0 * 60_000).toISOString(),
      boot: 17,
      run: 0xdeadbeef,
      seq: 3,
      machine: 4660,
      alert: 33,
      name: "decalc_alert",
      on: true,
    });
  });
});

describe("contacts", () => {
  const MIN = 60_000;
  const beat = (machine: number, over = "") =>
    get(`/v1/cursor?machine=${machine}&run=7&boot=17&up=60&heap=27648&heap_min=13312&stack_min=24576&rssi=-61&fw=35a47aa7-dirty${over}`, DEVICE);
  const all = async (table: string) => (await env.DB.prepare(`SELECT * FROM ${table}`).all()).results;
  /** Makes every contact so far `ms` older. */
  const age = (ms: number) => env.DB.prepare("UPDATE contacts SET last_ms = last_ms - ?1").bind(ms).run();

  it("stores what a heartbeat says and answers with the cursor", async () => {
    await post({ machine: 1, events: [brew()] });
    const before = Date.now();
    const res = await beat(1);
    expect(await res.json()).toEqual({ boot: 812, clock: 1, t: T0, total: 10_234, code: 3 });
    const [contact] = await all("contacts");
    expect(contact).toMatchObject({ machine: 1, run: 7, heap: 27_648, heap_min: 13_312, stack_min: 24_576, rssi: -61 });
    expect(contact.last_ms).toBeGreaterThanOrEqual(before);
    const [run] = await all("board_runs");
    expect(run).toMatchObject({ run: 7, boot: 17, fw: "35a47aa7-dirty" });
    expect(run.started_ms).toBeGreaterThanOrEqual(before - 60_000);
    expect(await all("outages")).toEqual([]);
  });

  it("keeps one row per run and the newest facts per machine", async () => {
    await beat(1);
    await get("/v1/cursor?machine=1&run=7&boot=17&up=660&heap=20000&rssi=-70&fw=other", DEVICE);
    expect(await all("board_runs")).toMatchObject([{ run: 7, fw: "35a47aa7-dirty" }]);
    expect(await all("contacts")).toMatchObject([{ machine: 1, heap: 20_000, heap_min: null, stack_min: null, rssi: -70 }]);
  });

  it("counts a batch as a contact and keeps the heartbeat's facts", async () => {
    await beat(1);
    await age(10 * MIN);
    const before = Date.now();
    await post({ machine: 1, signals: [signal()] });
    const [contact] = await all("contacts");
    expect(contact).toMatchObject({ run: 7, heap: 27_648, rssi: -61 });
    expect(contact.last_ms).toBeGreaterThanOrEqual(before);
  });

  it("does not count a plain cursor read, a batch without a machine, or a refused request", async () => {
    await get("/v1/cursor?machine=5", DEVICE);
    await post({ signals: [signal()] });
    await post({ machine: 1, events: [brew({ code: 0 })] });
    await beat(1).then(() => env.DB.prepare("DELETE FROM contacts").run());
    await get("/v1/cursor?machine=1&run=7", READ);
    expect(await all("contacts")).toEqual([]);
  });

  it("ignores malformed facts and unknown parameters", async () => {
    const res = await get("/v1/cursor?machine=1&run=7&boot=-1&up=x&heap=1e9&rssi=5&fw=a%20b&new=1", DEVICE);
    expect(res.status).toBe(200);
    expect(await all("contacts")).toMatchObject([{ machine: 1, run: 7, heap: null, rssi: null }]);
    expect(await all("board_runs")).toEqual([{ run: 7, boot: null, fw: null, started_ms: null }]);
    expect((await get("/v1/cursor?machine=2&run=99999999999", DEVICE)).status).toBe(200);
    expect(await all("contacts")).toHaveLength(1);
  });

  it("records one outage when contact resumes after more than 25 minutes", async () => {
    await beat(1);
    await age(24 * MIN);
    await beat(1);
    expect(await all("outages")).toEqual([]);
    await age(60 * MIN);
    const [{ last_ms }] = await all("contacts");
    await post({ machine: 1, events: [brew()] });
    await beat(1);
    const outages = await all("outages");
    expect(outages).toHaveLength(1);
    expect(outages[0]).toMatchObject({ machine: 1, from_ms: last_ms });
    expect((outages[0].to_ms as number) - (last_ms as number)).toBeGreaterThanOrEqual(60 * MIN);
  });

  it("does not take a machine swap for an outage", async () => {
    await beat(1);
    await age(24 * 60 * MIN);
    await env.DB.prepare("INSERT INTO contacts (machine, last_ms, run) VALUES (5, ?1, 7)").bind(Date.now()).run();
    await beat(1);
    expect(await all("outages")).toEqual([]);
  });

  describe("samples", () => {
    const HOUR = 60 * MIN;
    const heartbeat = { run: 7, boot: 17, up: 60, heap: 27_648, heapMin: 13_312, stackMin: 24_576, rssi: -61, fw: null };
    const at = (ms: number, over = {}) => env.DB.batch(contactStatements(env.DB, 1, ms, { ...heartbeat, ...over }));
    const start = Math.floor(Date.now() / HOUR) * HOUR;

    it("keeps the first heartbeat of each hour", async () => {
      await at(start + 5 * MIN);
      await at(start + 15 * MIN, { heap: 20_000 });
      await at(start + HOUR, { run: 8, heap: null, rssi: -70 });
      expect((await all("board_samples")).sort((a, b) => (a.at_ms as number) - (b.at_ms as number))).toMatchObject([
        { at_ms: start + 5 * MIN, run: 7, heap: 27_648, rssi: -61 },
        { at_ms: start + HOUR, run: 8, heap: null, rssi: -70 },
      ]);
    });

    it("reuses the slot of 90 days before", async () => {
      await at(start);
      await at(start + 90 * 24 * HOUR, { heap: 20_000 });
      expect(await all("board_samples")).toMatchObject([{ at_ms: start + 90 * 24 * HOUR, heap: 20_000 }]);
    });

    it("takes none from a batch or a heartbeat without readings", async () => {
      await post({ machine: 1, signals: [signal()] });
      await at(start, { heap: null, rssi: null });
      expect(await all("board_samples")).toEqual([]);
    });
  });

  it("records no outage for firmware that sends no heartbeats", async () => {
    await post({ machine: 1, events: [brew()] });
    await age(600 * MIN);
    await post({ machine: 1, events: [brew({ t: T0 + 600 })] });
    expect(await all("outages")).toEqual([]);
  });
});

describe("snapshots", () => {
  const snapshot = (over: Record<string, unknown> = {}) => ({
    machine: 4660,
    boot: 17,
    flags: TIME_VALID,
    t: T0,
    total: 10_234,
    at: T0 * 60,
    counters: { 2: 512, 3: 4010 },
    care: [12, 0, 7, 0, 3931, 0],
    ...over,
  });
  const push = (body: unknown, auth?: string | null) => post(body, { path: "/v1/snapshots", auth });
  const count = async () => (await env.DB.prepare("SELECT COUNT(*) AS n FROM snapshots").first<{ n: number }>())?.n;

  it("needs the device token", async () => {
    expect((await push(snapshot(), null)).status).toBe(401);
    expect((await push(snapshot(), READ)).status).toBe(401);
    expect((await get("/v1/snapshots/cursor?machine=1", READ)).status).toBe(401);
  });

  it("stores a baseline and answers with its identity", async () => {
    const res = await push(snapshot());
    expect(res.status).toBe(200);
    expect(await res.text()).toBe(`{"inserted":1,"duplicates":0,"boot":17,"clock":1,"t":${T0},"total":10234}`);
    expect(await env.DB.prepare("SELECT * FROM snapshots").first()).toMatchObject({
      machine: 4660, boot: 17, clock: 1, t: T0, total: 10_234, flags: 1, at: T0 * 60,
      counters: '{"2":512,"3":4010}', care: "[12,0,7,0,3931,0]",
    });
  });

  it("ignores a replay of the ring", async () => {
    const ring = [snapshot(), snapshot({ t: T0 + 1440, total: 10_270, at: undefined, care: undefined }), snapshot({ boot: 1, flags: 2, t: 3 })];
    for (const s of ring) expect(await (await push(s)).json()).toMatchObject({ inserted: 1, duplicates: 0 });
    for (const s of ring) expect(await (await push(s)).json()).toMatchObject({ inserted: 0, duplicates: 1 });
    expect(await count()).toBe(3);
  });

  it("keeps a cursor per machine, apart from the one of events", async () => {
    const cursor = async (path: string) => (await get(path, DEVICE)).json();
    expect(await cursor("/v1/snapshots/cursor?machine=4660")).toEqual({});
    await push(snapshot());
    await push(snapshot({ machine: 5, t: T0 + 7 }));
    expect(await cursor("/v1/snapshots/cursor?machine=4660")).toEqual({ boot: 17, clock: 1, t: T0, total: 10_234 });
    expect(await cursor("/v1/cursor?machine=4660")).toEqual({});
    await post({ machine: 4660, events: [brew({ t: T0 + 9 })] });
    expect(await cursor("/v1/snapshots/cursor?machine=4660")).toMatchObject({ t: T0 });
    expect((await get("/v1/snapshots/cursor", DEVICE)).status).toBe(400);
  });

  const invalid: [string, unknown, string, string?][] = [
    ["an array", [snapshot()], "bad_type"],
    ["an unknown field", snapshot({ reset: 1 }), "unknown_field", "reset"],
    ["no machine", snapshot({ machine: undefined }), "missing_field", "machine"],
    ["a unix stamp before 2024", snapshot({ t: 1000 }), "out_of_range", "t"],
    ["at before 2024", snapshot({ at: 1000 }), "out_of_range", "at"],
    ["no counters", snapshot({ counters: undefined }), "missing_field", "counters"],
    ["empty counters", snapshot({ counters: {} }), "out_of_range", "counters"],
    ["counters as a list", snapshot({ counters: [1] }), "bad_type", "counters"],
    ["the machine total as a product", snapshot({ counters: { 0: 1 } }), "out_of_range", "counters.0"],
    ["a care code as a product", snapshot({ counters: { 128: 1 } }), "out_of_range", "counters.128"],
    ["a product code spelled otherwise", snapshot({ counters: { "03": 1 } }), "out_of_range", "counters.03"],
    ["a count past 32 bits", snapshot({ counters: { 3: 2 ** 32 } }), "out_of_range", "counters.3"],
    ["a fractional count", snapshot({ counters: { 3: 1.5 } }), "bad_type", "counters.3"],
    ["five care counters", snapshot({ care: [1, 2, 3, 4, 5] }), "out_of_range", "care"],
    ["a care counter past 16 bits", snapshot({ care: [0, 0, 0, 0, 65_536, 0] }), "out_of_range", "care.4"],
    ["care as null", snapshot({ care: null }), "bad_type", "care"],
  ];
  for (const [name, body, error, at] of invalid) {
    it(`rejects ${name}`, async () => {
      const res = await push(body);
      expect(res.status).toBe(400);
      expect(await res.json()).toMatchObject(at === undefined ? { error } : { error, at });
      expect(await count()).toBe(0);
    });
  }
});

describe("readings", () => {
  const reading = (over: Record<string, unknown> = {}) => ({
    machine: 4660,
    run: 0xdeadbeef,
    seq: 0,
    at: T0 * 60 + 25,
    total: 10_234,
    wear: { cleaning: 10, descaling: 20 },
    ...over,
  });
  const push = (body: unknown, auth?: string | null) => post(body, { path: "/v1/readings", auth });
  const rows = async () => (await env.DB.prepare("SELECT * FROM readings ORDER BY run, seq, kind").all()).results;

  it("needs the device token", async () => {
    expect((await push(reading(), null)).status).toBe(401);
    expect((await push(reading(), READ)).status).toBe(401);
  });

  it("stores a row per value and is no contact", async () => {
    const res = await push(reading());
    expect(res.status).toBe(200);
    expect(await res.text()).toBe('{"inserted":2,"duplicates":0}');
    const common = { run: 0xdeadbeef, seq: 0, machine: 4660, at: T0 * 60 + 25, total: 10_234 };
    expect(await rows()).toMatchObject([
      { ...common, kind: "cleaning", value: 10 },
      { ...common, kind: "descaling", value: 20 },
    ]);
    expect(await env.DB.prepare("SELECT * FROM contacts").first()).toBeNull();
  });

  it("ignores a retry, even one dated since", async () => {
    await push(reading({ at: undefined }));
    expect(await (await push(reading())).json()).toEqual({ inserted: 0, duplicates: 2 });
    expect(await rows()).toMatchObject([{ at: null }, { at: null }]);
  });

  it("keeps the same values read again later, or by another run", async () => {
    for (const r of [reading(), reading({ seq: 1 }), reading({ run: 1 })]) {
      expect(await (await push(r)).json()).toEqual({ inserted: 2, duplicates: 0 });
    }
  });

  const invalid: [string, unknown, string, string?][] = [
    ["an array", [reading()], "bad_type"],
    ["an unknown field", reading({ boot: 1 }), "unknown_field", "boot"],
    ["no machine", reading({ machine: undefined }), "missing_field", "machine"],
    ["no run", reading({ run: undefined }), "missing_field", "run"],
    ["no total", reading({ total: undefined }), "missing_field", "total"],
    ["at before 2024", reading({ at: 1000 }), "out_of_range", "at"],
    ["no wear", reading({ wear: undefined }), "missing_field", "wear"],
    ["empty wear", reading({ wear: {} }), "out_of_range", "wear"],
    ["wear as a list", reading({ wear: [10] }), "bad_type", "wear"],
    ["an unknown service", reading({ wear: { milk: 1 } }), "unknown_field", "wear.milk"],
    ["the machine's mark for no interval", reading({ wear: { filter_change: 255 } }), "out_of_range", "wear.filter_change"],
  ];
  for (const [name, body, error, at] of invalid) {
    it(`rejects ${name}`, async () => {
      const res = await push(body);
      expect(res.status).toBe(400);
      expect(await res.json()).toMatchObject(at === undefined ? { error } : { error, at });
      expect(await rows()).toEqual([]);
    });
  }
});
