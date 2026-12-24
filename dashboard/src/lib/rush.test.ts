import { describe, expect, it } from "vitest";
import { midnightUtc } from "./time";
import {
  bestOf, binGaps, busyShare, countBrews, detectRuns, expectedInWindow, gapsBetween, idleBetween, latestBrews,
  longestRun, monthlyMeans, packLanes, rightNow, slotProfile, streaks, stripRuns, type Brew,
} from "./rush";

const NINE = midnightUtc("2026-12-17") + 9 * 3600;

function brew(ts: number, over: Partial<Brew> = {}): Brew {
  return { ts, code: 0x03, n: 1, durationS: 40, exact: true, approx: false, ...over };
}
const at = (...offsets: number[]) => offsets.map((o) => brew(NINE + o));

describe("detectRuns", () => {
  it("joins brews exactly the threshold apart and splits just past it", () => {
    expect(detectRuns(at(0, 120, 240, 361), 120, 2).map((r) => r.rows.length)).toEqual([3]);
    expect(detectRuns(at(0, 120, 240, 361), 120, 1).map((r) => r.rows.length)).toEqual([3, 1]);
  });
  it("keeps only runs with enough brews, counting n", () => {
    expect(detectRuns(at(0, 60, 120, 180))).toEqual([]);
    const [run] = detectRuns([...at(0, 60, 120), brew(NINE + 180, { n: 2 })]);
    expect(run).toMatchObject({ brews: 5, start: NINE, end: NINE + 180 });
  });
  it("returns nothing without brews", () => {
    expect(detectRuns([])).toEqual([]);
    expect(longestRun([])).toBeNull();
  });
  it("prefers the earliest of equally long runs", () => {
    const runs = detectRuns(at(0, 60, 1000, 1060), 120, 2);
    expect(longestRun(runs)!.start).toBe(NINE);
  });
});

describe("gaps", () => {
  const all = () => true;
  it("does not pair brews across midnight", () => {
    const midnight = midnightUtc("2026-12-17");
    expect(gapsBetween([brew(midnight - 60), brew(midnight + 60), brew(midnight + 90)], all)).toEqual([30]);
  });
  it("skips approximate times and excluded days", () => {
    expect(gapsBetween([brew(NINE), brew(NINE, { approx: true }), ...at(60, 180)], all)).toEqual([120]);
    expect(gapsBetween(at(0, 60), () => false)).toEqual([]);
  });
  it("measures idle time from the previous end to the next start", () => {
    expect(idleBetween(at(0, 100), all)).toEqual([60]);
    expect(idleBetween(at(0, 30), all)).toEqual([0]);
  });
  it("needs exact times and a believable duration", () => {
    expect(idleBetween([brew(NINE, { exact: false }), brew(NINE + 100)], all)).toEqual([]);
    expect(idleBetween([brew(NINE), brew(NINE + 100, { durationS: null })], all)).toEqual([]);
    expect(idleBetween([brew(NINE), brew(NINE + 100, { durationS: 2 })], all)).toEqual([]);
    expect(idleBetween([brew(NINE), brew(NINE + 100, { durationS: 11, code: 0x0d })], all)).toEqual([89]);
    expect(idleBetween([brew(NINE, { approx: true }), brew(NINE + 100)], all)).toEqual([]);
    expect(idleBetween([brew(NINE), brew(NINE + 100, { approx: true })], all)).toEqual([]);
  });
  it("bins with inclusive upper edges and an open last bin", () => {
    expect(binGaps([0, 60, 61, 120, 121, 9999], [60, 120]).map((b) => b.n)).toEqual([2, 2, 2]);
  });
});

describe("records", () => {
  it("counts by day, clock hour and week", () => {
    const { days, hours, weeks } = countBrews([...at(0, 60), brew(NINE + 3600)]);
    expect([...days]).toEqual([["2026-12-17", 3]]);
    expect([...hours]).toEqual([["2026-12-17 09", 2], ["2026-12-17 10", 1]]);
    expect([...weeks]).toEqual([["2026-12-14", 3]]);
  });
  it("gives a tie to the earliest and names the runner-up", () => {
    expect(bestOf(new Map([["b", 3], ["a", 3], ["c", 1]]))).toEqual({ key: "a", n: 3, runnerUp: { key: "b", n: 3 } });
    expect(bestOf(new Map())).toBeNull();
  });
  it("keeps a streak alive while today has no brew yet", () => {
    const days = new Map([["2026-08-10", 1], ["2026-08-11", 1], ["2026-08-13", 1]]);
    expect(streaks(days, "2026-08-14")).toEqual({
      current: { first: "2026-08-13", days: 1 },
      longest: { first: "2026-08-10", days: 2 },
      zeroDays: 1,
    });
    expect(streaks(days, "2026-08-15").current).toBeNull();
  });
  it("averages complete workdays only", () => {
    const days = new Map([["2026-09-09", 40], ["2026-09-10", 5], ["2026-09-12", 90], ["2026-09-14", 60], ["2026-09-15", 3]]);
    const september = monthlyMeans(days, "2026-09-15", new Set(["2026-09-10", "2026-09-11"])).at(-1)!;
    expect(september.month).toBe("2026-09-01");
    expect(september.days).toBe(8);
    expect(september.mean).toBeCloseTo(100 / 8);
  });
});

describe("profiles", () => {
  it("averages a slot over the days asked for, empty ones included", () => {
    const p = slotProfile(at(0, 60, 700), ["2026-12-16", "2026-12-17"], 600);
    expect([p[54], p[55], p[56]]).toEqual([1, 0.5, 0]);
  });
  it("blends the two slots a rolling window covers", () => {
    expect(expectedInWindow([4, 2], 600, 900)).toBe(3);
    expect(expectedInWindow([4, 2], 600, 0)).toBe(0);
  });
  it("fills unknown durations with the product's median", () => {
    const share = busyShare([brew(NINE), brew(NINE + 60, { durationS: null })], ["2026-12-17"], 1800);
    expect(share[18]).toBeCloseTo(80 / 1800);
  });
  it("does not learn a product's duration from estimated or partial ones", () => {
    const rows = [brew(NINE), brew(NINE + 60, { durationS: 90, approx: true }), brew(NINE + 120, { durationS: 20, partial: true })];
    expect(busyShare(rows, ["2026-12-17"], 1800)[18]).toBeCloseTo(120 / 1800);
  });
});

describe("latestBrews", () => {
  it("keeps the last hour, and all of a rush that began before it", () => {
    const now = NINE + 4000;
    expect(latestBrews(at(0, 500, 1000), now).map((b) => b.ts - NINE)).toEqual([500, 1000]);
    expect(latestBrews(at(0, 200, 300, 420), now).map((b) => b.ts - NINE)).toEqual([200, 300, 420]);
  });
  it("keeps the last brew however old", () => {
    expect(latestBrews(at(0, 500), NINE + 90_000)).toHaveLength(1);
    expect(latestBrews([], NINE)).toEqual([]);
  });
});

describe("stripRuns", () => {
  it("takes the longest or the latest, newest first on a tie", () => {
    const runs = Array.from({ length: 8 }, (_, i) => ({ start: i, brews: i === 0 ? 9 : 5 }));
    expect(stripRuns(runs, "longest").map((r) => r.start)).toEqual([0, 7, 6, 5, 4, 3]);
    expect(stripRuns(runs, "latest").map((r) => r.start)).toEqual([7, 6, 5, 4, 3, 2]);
  });
});

describe("rightNow", () => {
  it("reads as quiet when idle", () => {
    expect(rightNow([], NINE)).toEqual({ recent: 0, last: null, run: null, pace: "quiet" });
    expect(rightNow(at(0), NINE + 3600)).toMatchObject({ recent: 0, pace: "quiet" });
  });
  it("goes from light to busy with the count", () => {
    expect(rightNow(at(0, 300), NINE + 310).pace).toBe("light");
    expect(rightNow(at(0, 200, 400), NINE + 410).pace).toBe("busy");
  });
  it("reports a rush only while it can still grow", () => {
    const rows = at(0, 60, 120, 180, 240);
    expect(rightNow(rows, NINE + 300)).toMatchObject({ pace: "rush", run: { brews: 5 } });
    expect(rightNow(rows, NINE + 361)).toMatchObject({ pace: "busy", run: null });
  });
});

it("packs overlapping intervals into separate lanes", () => {
  expect(packLanes([{ from: 0, to: 5 }, { from: 2, to: 6 }, { from: 5, to: 8 }])).toEqual([0, 1, 0]);
});
