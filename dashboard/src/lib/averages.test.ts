import { describe, expect, it } from "vitest";
import {
  MINUTES_PER_DAY,
  averageWeek,
  daysByWeekday,
  minuteOfWeek,
  overlayWeeks,
  quarterProfile,
  rollingMean,
  type OverlaidBrew,
} from "./averages";
import { midnightUtc } from "./time";

const at = (date: string, hour: number, minute = 0) => midnightUtc(date) + hour * 3600 + minute * 60;

describe("rollingMean", () => {
  it("averages each workday with the four before it", () => {
    const totals = new Map([["2026-12-07", 10], ["2026-12-08", 20], ["2026-12-09", 30], ["2026-12-10", 40], ["2026-12-11", 50], ["2026-12-14", 60]]);
    expect([...rollingMean([...totals.keys()], (d) => totals.get(d)!)]).toEqual([
      ["2026-12-11", 30],
      ["2026-12-14", 40],
    ]);
  });
});

describe("overlayWeeks", () => {
  it("places both sides of a clock change at the same wall-clock minute", () => {
    expect(minuteOfWeek(at("2026-10-23", 9, 5))).toBe(4 * MINUTES_PER_DAY + 545);
    expect(minuteOfWeek(at("2026-10-30", 9, 5))).toBe(4 * MINUTES_PER_DAY + 545);
  });
});

describe("averageWeek", () => {
  const TWO = new Array<number>(7).fill(2);
  // Two weeks: Mondays at 09:00 and 15:00, and a Thursday at 10:30 in one of them.
  const brews = overlayWeeks([
    { ts: at("2026-12-07", 9), code: 3, n: 4 },
    { ts: at("2026-12-07", 15), code: 3, n: 2 },
    { ts: at("2026-12-14", 9), code: 3, n: 2 },
    { ts: at("2026-12-17", 10, 30), code: 3, n: 1 },
  ]);

  it("divides each weekday by its number of days", () => {
    const r = averageWeek(brews, TWO);
    expect(r.weekday).toEqual([4, 0, 0, 0.5, 0, 0, 0]);
    expect(r.weekdayFull).toEqual(r.weekday);
    expect([r.hour[9], r.hour[10], r.hour[15], r.total]).toEqual([3, 0.5, 1, 4.5]);
  });

  it("stops at the cutoff but keeps whole days apart", () => {
    const r = averageWeek(brews, TWO, 12 * 60);
    expect(r.weekday).toEqual([3, 0, 0, 0, 0, 0, 0]);
    expect(r.weekdayFull).toEqual([4, 0, 0, 0.5, 0, 0, 0]);
    expect([r.hour[9], r.hour[10], r.hour[15], r.total]).toEqual([3, 0, 0, 3]);
  });

  it("averages a weekday over fewer days when some are incomplete", () => {
    const days = daysByWeekday("2026-12-07", "2026-12-21", "2026-12-21", new Set(["2026-12-14"]));
    expect(days).toEqual([1, 2, 2, 2, 2, 2, 2]);
    expect(averageWeek(brews.slice(0, 2), days).weekday[0]).toBe(6);
  });

  it("excludes the cutoff minute", () => {
    const thursday = 3 * MINUTES_PER_DAY + 630;
    expect(averageWeek(brews, TWO, thursday).weekday[3]).toBe(0);
    expect(averageWeek(brews, TWO, thursday + 1).weekday[3]).toBe(0.5);
  });
});

describe("quarterProfile", () => {
  const brews: OverlaidBrew[] = [
    [9 * 60 + 14, 10],
    [MINUTES_PER_DAY + 9 * 60 + 15, 20],
    [5 * MINUTES_PER_DAY + 9 * 60, 100],
    [6 * 60, 10],
  ];

  it("averages over workdays, at every hour", () => {
    const { slots } = quarterProfile(brews, 20);
    expect(slots).toHaveLength(96);
    expect([slots[24], slots[36], slots[37]]).toEqual([0.5, 0.5, 1]);
  });

  it("adds up every day without a workday count", () => {
    expect(quarterProfile(brews, null).slots[36]).toBe(110);
  });
});
