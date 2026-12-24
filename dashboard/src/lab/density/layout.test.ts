import { describe, expect, it } from "vitest";
import { midnightUtc } from "@/lib/time";
import type { EventItem } from "@/lib/types/event";
import { DAY_S, binDay, daySecond, dropRepeatedCare, hourRange, hourSlice, nearestMark, rateAt, splitDays, swarm } from "./layout";

const DAY = "2026-12-17";
const at = (h: number, m = 0, s = 0) => midnightUtc(DAY) + h * 3600 + m * 60 + s;

function event(ts: number, code = 0x03, n = 1): EventItem {
  return { ts, code, n, exact: true, name: "", care: code >= 0x80, approx: false, volumeMl: null, strengthBeans: null, durationS: null, loaner: false };
}

describe("splitDays", () => {
  it("keeps empty days and puts midnight in the day it starts", () => {
    const days = splitDays([event(at(0)), event(at(24)), event(at(9), 0x80), event(at(10), 0x12, 2)], DAY, "2026-12-20");
    expect(days.map((d) => [d.date, d.total, d.care.length])).toEqual([
      ["2026-12-17", 3, 1],
      ["2026-12-18", 1, 0],
      ["2026-12-19", 0, 0],
    ]);
  });

  it("keeps the 25-hour day of the October clock change whole", () => {
    const [day] = splitDays([event(midnightUtc("2026-10-26") - 1)], "2026-10-25", "2026-10-26");
    expect(day!.end - day!.start).toBe(25 * 3600);
    expect(day!.total).toBe(1);
  });
});

describe("dropRepeatedCare", () => {
  it("drops the same care programme within a day of the first, and no brew", () => {
    const events = [event(0, 0x80), event(10, 0x82), event(20, 0x80), event(25), event(26), event(DAY_S + 20, 0x80)];
    expect(dropRepeatedCare(events).map((e) => e.ts)).toEqual([0, 10, 25, 26, DAY_S + 20]);
  });
});

describe("axis", () => {
  it("shows 07h-20h unless a timestamp is outside", () => {
    expect(hourRange([])).toEqual([7, 20]);
    expect(hourRange([at(6, 59), at(20, 1)])).toEqual([6, 21]);
  });

  it("clamps to the day, with its end at 24 h", () => {
    const day = { start: at(0), end: at(24) };
    expect(daySecond(at(9, 30), day)).toBe(9.5 * 3600);
    expect(daySecond(at(24), day)).toBe(DAY_S);
    expect(daySecond(at(-2), day)).toBe(0);
  });
});

describe("swarm", () => {
  it("stacks only dots that would touch, reusing the lowest free level", () => {
    expect(swarm([], 6)).toEqual([]);
    expect(swarm([0, 2, 4, 6, 20], 6)).toEqual([0, 1, 2, 0, 0]);
    expect(swarm([5, 5, 5], 6)).toEqual([0, 1, 2]);
  });
});

describe("binDay", () => {
  it("counts by product, includes empty bins and starts a bin on its boundary", () => {
    const bins = binDay([event(at(9, 0)), event(at(9, 14, 59), 0x12), event(at(9, 15), 0x03, 2)], 7, 20, 15);
    expect(bins).toHaveLength(52);
    expect(bins[8]).toMatchObject({ from: 9 * 3600, total: 2, counts: { coffee: 1, espressi2: 1 } });
    expect(bins[9]).toMatchObject({ total: 2, counts: { coffee: 2 } });
    expect(bins[10]!.total).toBe(0);
    expect(bins.reduce((sum, b) => sum + b.total, 0)).toBe(4);
  });
});

describe("rateAt", () => {
  it("integrates to the number of brews", () => {
    const points = [{ second: 36_000, n: 1 }, { second: 37_000, n: 2 }];
    let brews = 0;
    for (let s = 0; s < DAY_S; s += 60) brews += rateAt(points, s, 600) / 60;
    expect(brews).toBeCloseTo(3, 3);
    expect(rateAt([], 36_000, 600)).toBe(0);
  });
});

describe("hourSlice", () => {
  it("cuts a brew that began in the previous hour", () => {
    expect(hourSlice(9 * 3600 + 60, 45)).toEqual({ hour: 9, from: 15, to: 60 });
    expect(hourSlice(9 * 3600 + 20, 45)).toEqual({ hour: 9, from: 0, to: 20 });
    expect(hourSlice(9 * 3600 + 20, null)).toEqual({ hour: 9, from: 20, to: 20 });
  });
});

describe("nearestMark", () => {
  const marks = [{ x: 10, y: 0 }, { x: 40, y: 0, w: 40 }];
  it("finds the closest mark within reach, counting a wide mark as its whole width", () => {
    expect(nearestMark(marks, 12, 0, 24, "xy")).toBe(0);
    expect(nearestMark(marks, 55, 0, 24, "xy")).toBe(1);
    expect(nearestMark(marks, 100, 0, 24, "xy")).toBe(-1);
    expect(nearestMark(marks, 10, 50, 24, "xy")).toBe(-1);
    expect(nearestMark(marks, 10, 50, 24, "x")).toBe(0);
  });
});
