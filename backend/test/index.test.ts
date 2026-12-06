import { env, exports } from "cloudflare:workers";
import { beforeEach, describe, expect, it } from "vitest";

const DEVICE = "Bearer test-device-token";
const READ = "Bearer test-read-token";
const BASE = "https://coffee-log.test";

// 2026-12-06T10:00Z in unix minutes.
const T0 = 29_420_520;
const TIME_VALID = 1;
const APPROX = 8;

function post(body: unknown, init: { auth?: string | null; type?: string; raw?: string } = {}) {
  const headers: Record<string, string> = { "content-type": init.type ?? "application/json" };
  const auth = init.auth === undefined ? DEVICE : init.auth;
  if (auth !== null) headers.authorization = auth;
  return exports.default.fetch(
    new Request(`${BASE}/v1/events`, {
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
    env.DB.prepare("DELETE FROM anchors"),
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

describe("ingest", () => {
  it("accepts a batch and returns the cursor", async () => {
    const res = await post({
      machine: 4660,
      events: [brew(), brew({ t: T0 + 3, total: 10_235, code: 2 }), brew({ t: T0 + 3, code: 0x80 })],
    });
    expect(res.status).toBe(200);
    expect(await res.text()).toBe(
      `{"inserted":3,"duplicates":0,"boot":812,"clock":1,"t":${T0 + 3},"total":10235}`,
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
    });
    const row = await env.DB.prepare("SELECT n FROM events WHERE t = ?").bind(T0).first<{ n: number }>();
    expect(row?.n).toBe(1);
  });

  it("counts a repeat inside one batch as a duplicate", async () => {
    const res = await post({ machine: 1, events: [brew(), brew()] });
    expect(await res.json()).toMatchObject({ inserted: 1, duplicates: 1 });
  });

  it("dedupes a live push and its replay into one row, keeping the live detail", async () => {
    const live = brew({ flags: TIME_VALID, ml: 115, strength: 16, sec: 42, dur: 31 });
    const replay = brew({ flags: TIME_VALID, ml: 115, strength: 16 });
    await post({ machine: 7, events: [live] });
    expect(await (await post({ machine: 7, events: [replay] })).json()).toMatchObject({
      inserted: 0,
      duplicates: 1,
    });
    const rows = await env.DB.prepare("SELECT sec, duration_s, volume_ml FROM events").all();
    expect(rows.results).toEqual([{ sec: 42, duration_s: 31, volume_ml: 115 }]);
  });

  it("fills in live detail when the live push lands after the replay", async () => {
    await post({ machine: 7, events: [brew()] });
    const res = await post({ machine: 7, events: [brew({ ml: 115, sec: 42, dur: 31 })] });
    expect(await res.json()).toMatchObject({ inserted: 0, duplicates: 1 });
    const rows = await env.DB.prepare("SELECT sec, duration_s, volume_ml FROM events").all();
    expect(rows.results).toEqual([{ sec: 42, duration_s: 31, volume_ml: 115 }]);
  });

  it("keeps uptime and unix stamps with the same number apart", async () => {
    const res = await post({
      machine: 1,
      events: [brew({ flags: 0, t: 30 }), brew({ flags: 0, t: 30, boot: 813 })],
    });
    expect(await res.json()).toMatchObject({ inserted: 2, boot: 813, clock: 0, t: 30 });
  });

  it("orders the cursor by boot, then clock, then minute, then total", async () => {
    await post({
      machine: 1,
      events: [
        brew({ boot: 5, t: T0 + 100 }),
        brew({ boot: 6, flags: 0, t: 2 }),
        brew({ boot: 6, flags: 0, t: 9, total: 1 }),
        brew({ boot: 6, t: T0, total: 3 }),
        brew({ boot: 6, t: T0, total: 4, code: 0x82 }),
      ],
    });
    expect(await (await get("/v1/cursor?machine=1", DEVICE)).json()).toEqual({
      boot: 6,
      clock: 1,
      t: T0,
      total: 4,
    });
  });

  it("keeps cursors per machine", async () => {
    await post({ machine: 1, events: [brew({ t: T0 + 50 })] });
    await post({ machine: 2, events: [brew()] });
    expect(await (await get("/v1/cursor?machine=2", DEVICE)).json()).toMatchObject({ t: T0 });
    expect(await (await get("/v1/cursor?machine=3", DEVICE)).json()).toEqual({});
  });

  it("accepts signals and anchors alone, without a machine or cursor", async () => {
    const res = await post({
      signals: [
        { boot: 812, seq: 0, flags: 0, t: 0, status: "booting" },
        { boot: 812, seq: 1, flags: TIME_VALID, t: T0, sec: 5, alert: 1, on: true },
      ],
      anchors: [{ boot: 812, up: 3, unix: T0 - 1 }],
    });
    expect(await res.text()).toBe('{"inserted":2,"duplicates":0}');
    const again = await post({ signals: [{ boot: 812, seq: 1, flags: 0, t: 1, alert: 1, on: false }] });
    expect(await again.json()).toEqual({ inserted: 0, duplicates: 1 });
  });

  it("dates uptime events through their boot's anchor on the read side", async () => {
    await post({
      machine: 1,
      events: [brew({ boot: 9, flags: 0, t: 10 }), brew({ boot: 10, flags: 0, t: 10, total: 1 })],
      anchors: [{ boot: 9, up: 4, unix: T0 }],
    });
    const body = (await (await get("/v1/events")).json()) as { events: Record<string, unknown>[] };
    expect(body.events.map((e) => [e.boot, e.at, e.dated_by])).toEqual([
      [10, null, null],
      [9, new Date((T0 + 6) * 60_000).toISOString(), "anchor"],
    ]);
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
    ["sec 60", { machine: 1, events: [brew({ sec: 60 })] }, "out_of_range", "events[0].sec"],
    ["unix stamp before 2024", { machine: 1, events: [brew({ t: 1000 })] }, "out_of_range", "events[0].t"],
    ["unknown event field", { machine: 1, events: [brew({ x: 1 })] }, "unknown_field", "events[0].x"],
    ["too many events", { machine: 1, events: Array.from({ length: 257 }, () => brew()) }, "too_many", "events"],
    ["signal with both", { signals: [{ boot: 1, seq: 1, flags: 0, t: 1, alert: 1, on: true, status: "x" }] }, "bad_signal", "signals[0]"],
    ["alert without on", { signals: [{ boot: 1, seq: 1, flags: 0, t: 1, alert: 1 }] }, "bad_type", "signals[0].on"],
    ["bad status", { signals: [{ boot: 1, seq: 1, flags: 0, t: 1, status: "Wi-Fi" }] }, "bad_type", "signals[0].status"],
    ["alert bit 64", { signals: [{ boot: 1, seq: 1, flags: 0, t: 1, alert: 64, on: true }] }, "out_of_range", "signals[0].alert"],
    ["anchor before 2024", { anchors: [{ boot: 1, up: 1, unix: 5 }] }, "out_of_range", "anchors[0].unix"],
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
  it("lists recent events newest first with names", async () => {
    await post({
      machine: 1,
      events: [brew({ ml: 115, strength: 16, sec: 42, dur: 31 }), brew({ t: T0 + 5, code: 0x82, flags: TIME_VALID | APPROX })],
    });
    const body = (await (await get("/v1/events?limit=10")).json()) as { events: Record<string, unknown>[] };
    expect(body.events).toHaveLength(2);
    expect(body.events[0]).toMatchObject({ kind: "care", name: "descaling", approx: true, live: false });
    expect(body.events[1]).toMatchObject({
      kind: "brew",
      name: "Coffee",
      at: new Date(T0 * 60_000 + 42_000).toISOString(),
      volume_ml: 115,
      strength_beans: 8,
      duration_s: 31,
      live: true,
    });
    const brews = (await (await get("/v1/events?kind=brew")).json()) as { events: unknown[] };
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
      ],
    });
    const body = (await (await get("/v1/daily?days=2&offset=60")).json()) as {
      days: { brews: number; care: number; products: Record<string, number> }[];
      undated_brews: number;
    };
    const total = body.days.reduce((s, d) => s + d.brews, 0);
    expect(total).toBe(4);
    expect(body.days.reduce((s, d) => s + d.care, 0)).toBe(1);
    expect(body.undated_brews).toBe(1);
  });

  it("lists signals with alert names", async () => {
    await post({ signals: [{ boot: 1, seq: 3, flags: TIME_VALID, t: T0, alert: 33, on: true }] });
    const body = (await (await get("/v1/signals")).json()) as { signals: unknown[] };
    expect(body.signals).toEqual([
      { at: new Date(T0 * 60_000).toISOString(), boot: 1, seq: 3, machine: null, alert: 33, name: "decalc_alert", on: true },
    ]);
  });
});
