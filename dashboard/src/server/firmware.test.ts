// Every section's data over what the firmware's own requests leave in the
// database, stored by the backend's Worker. See "Wire fixtures" in
// backend/README.md.

import { readFileSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { Miniflare } from "miniflare";
import { build, type Rollup } from "vite";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { unpackResult } from "@/lib/event-columns";
import { localParts } from "@/lib/time";
import type { TimelineData } from "@/lib/types/timeline";
import { getCalendar } from "./calendar";
import { getCare } from "./care";
import { getContact } from "./contact";
import { getDaily } from "./daily";
import { allEvents, allSignals, countedByMachine } from "./db";
import { getOverview } from "./overview";
import { getPace } from "./pace";
import { getPatterns } from "./patterns";
import { getRecords, getRushNow } from "./rush";
import { getSupplies } from "./supplies";
import { getTimeline } from "./timeline";
import { litreRecords, volumeDays, waterTank } from "./volume";

const BACKEND = fileURLToPath(new URL("../../../backend/", import.meta.url));
// Two days after the first request of the fixtures.
const NOW = Date.parse("2026-12-08T12:00:00Z");
const MEASURES = ["brews", "cups", "ml"] as const;

interface Sent {
  name: string;
  method: string;
  path: string;
  headers: Record<string, string>;
  body: string | null;
}

const requests = readFileSync(`${BACKEND}test/fixtures/requests.jsonl`, "utf8")
  .trimEnd()
  .split("\n")
  .map((line) => JSON.parse(line) as Sent);
const bodies = requests.flatMap((r) => (r.body === null ? [] : [JSON.parse(r.body) as { events?: { at?: number }[]; signals?: unknown[] }]));

async function bundleBackend(): Promise<string> {
  const built = (await build({
    configFile: false,
    root: BACKEND,
    logLevel: "silent",
    build: { write: false, minify: false, target: "esnext", lib: { entry: "src/index.ts", formats: ["es"] } },
  })) as Rollup.RollupOutput[];
  return built[0]!.output[0].code;
}

let backend: Miniflare;
let db: D1Database;

beforeAll(async () => {
  const contents = await bundleBackend();
  backend = new Miniflare({
    workers: [
      {
        config: {
          name: "coffee-log",
          compatibilityDate: "2026-12-17",
          manifest: { mainModule: "index.js", modulesRoot: "/", modules: { "index.js": { type: "esm", contents } } },
          env: {
            DB: { type: "d1", id: "coffee-log" },
            DEVICE_TOKEN: { type: "text", value: "test-device-token" },
            READ_TOKEN: { type: "text", value: "test-read-token" },
          },
        },
      },
    ],
  });
  db = (await backend.getD1Database("DB")) as unknown as D1Database;
  for (const name of readdirSync(`${BACKEND}migrations`).sort()) {
    const sql = readFileSync(`${BACKEND}migrations/${name}`, "utf8").replace(/^\s*--.*$/gm, "");
    await db.batch(sql.split(";").filter((s) => s.trim()).map((s) => db.prepare(s)));
  }
  for (const { name, method, path, headers, body } of requests) {
    const { host, "content-length": _, ...rest } = headers;
    const response = await backend.dispatchFetch(`https://${host}${path}`, { method, headers: rest, body });
    expect(response.status, name).toBe(200);
  }
  // The Worker ran on the real clock.
  await db.batch([
    db.prepare("UPDATE contacts SET last_ms = ?1").bind(NOW),
    db.prepare("UPDATE events SET received_ms = ?1").bind(NOW),
    db.prepare("UPDATE signals SET received_ms = ?1").bind(NOW),
    db.prepare("UPDATE readings SET received_ms = ?1").bind(NOW),
  ]);
  vi.useFakeTimers({ now: NOW, toFake: ["Date"] });
}, 60_000);

afterAll(async () => {
  vi.useRealTimers();
  await backend?.dispose();
});

describe("the sections over the firmware's requests", () => {
  it("read every row", async () => {
    const { dated, undated } = await allEvents(db);
    const sent = bodies.flatMap((b) => b.events ?? []);
    expect(dated).toHaveLength(sent.filter((e) => e.at !== undefined).length);
    expect(undated).toHaveLength(sent.filter((e) => e.at === undefined).length);
    expect(await allSignals(db)).toHaveLength(bodies.flatMap((b) => b.signals ?? []).length);
    expect(await countedByMachine(db)).not.toHaveLength(0);
  });

  it("read the service percentages of the regular machine", async () => {
    const { wear } = (await getOverview(db)).maintenance;
    expect(wear).toMatchObject([
      { kind: "descaling", percent: 10, left: null },
      { kind: "cleaning", percent: 20 },
    ]);
    // 20 % after 42 brews, right to one step of 10.
    const [, to] = wear[1]!.left!.brews;
    expect(to).toBeCloseTo(4200 / 10 - 42);
  });

  it.each([
    ["overview", getOverview],
    ["contact", getContact],
    ["care", getCare],
    ["calendar", getCalendar],
    ["supplies", getSupplies],
    ["rush", getRushNow],
    ["records", getRecords],
    ["volume days", volumeDays],
    ["water tank", waterTank],
    ["litre records", litreRecords],
    ["pace", (d: D1Database) => getPace(d, undefined)],
    ["pace of an earlier week", (d: D1Database) => getPace(d, "2026-11-30")],
  ])("load %s", async (_, load: (db: D1Database) => Promise<unknown>) => {
    JSON.stringify(await load(db), (key, value) => {
      if (typeof value === "number") expect(value, key).not.toBeNaN();
      return value;
    });
  });

  it.each(["30", "90", "all"] as const)("load the daily chart over %s", async (range) => {
    for (const measure of MEASURES) expect((await getDaily(db, range, measure)).buckets).not.toHaveLength(0);
  });

  it.each(["week", "4w", "12w", "all"] as const)("load the patterns of %s", async (mode) => {
    for (const week of ["2026-11-30", "2026-12-07"]) {
      for (const compare of ["none", "12w", "all"] as const) {
        for (const measure of MEASURES) await getPatterns(db, mode, week, compare, measure);
      }
    }
  });

  it.each(["day", "week", "month"] as const)("load the timeline by %s", async (zoom) => {
    const { dated } = await allEvents(db);
    const dates = new Set(dated.map((e) => localParts(e.ts).date));
    let events = 0;
    for (const date of dates) {
      const timeline = unpackResult<TimelineData>(await getTimeline(db, zoom, date));
      events += timeline.events.length;
    }
    expect(events).toBeGreaterThan(0);
  });
});
