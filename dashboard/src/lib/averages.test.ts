import { describe, expect, it } from "vitest";
import {
  MINUTES_PER_DAY,
  firstFullMonday,
  minuteOfWeek,
  overlayWeeks,
  quarterProfile,
  referenceAverage,
  rollingWorkdayAverage,
  workdayAverage,
  type OverlaidBrew,
} from "./averages";
import { addDays, midnightUtc } from "./time";

const at = (date: string, hour: number, minute = 0) => midnightUtc(date) + hour * 3600 + minute * 60;

/** Consecutive days from Monday 2026-12-07. */
const days = (totals: number[]) => totals.map((total, i) => ({ date: addDays("2026-12-07", i), total }));

describe("firstFullMonday", () => {
  it("skips the week the data starts in, unless it starts on its Monday", () => {
    expect(firstFullMonday("2026-08-09")).toBe("2026-08-10");
    expect(firstFullMonday("2026-08-10")).toBe("2026-08-10");
    expect(firstFullMonday("2026-08-11")).toBe("2026-08-17");
  });
});

describe("workdayAverage", () => {
  it("leaves out weekends and the running day", () => {
    const d = days([50, 40, 60, 50, 30, 4, 2, 10]);
    expect(workdayAverage(d, "2026-12-14")).toEqual({ average: 46, days: 5 });
    expect(workdayAverage(d, "2026-12-15")).toEqual({ average: 40, days: 6 });
  });

  it("counts workdays without brews", () => {
    expect(workdayAverage(days([30, 0]), "2026-12-09")).toEqual({ average: 15, days: 2 });
  });

  it("is null without a finished workday", () => {
    expect(workdayAverage(days([8]), "2026-12-07")).toBeNull();
  });
});

describe("rollingWorkdayAverage", () => {
  it("spans the weekend and stops before the running day", () => {
    const r = rollingWorkdayAverage(days([10, 20, 30, 40, 50, 99, 99, 60, 5]), "2026-12-15");
    expect([...r]).toEqual([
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

describe("referenceAverage", () => {
  // Two weeks: Mondays at 09:00 and 15:00, and a Thursday at 10:30 in one of them.
  const brews = overlayWeeks([
    { ts: at("2026-12-07", 9), code: 3, n: 4 },
    { ts: at("2026-12-07", 15), code: 3, n: 2 },
    { ts: at("2026-12-14", 9), code: 3, n: 2 },
    { ts: at("2026-12-17", 10, 30), code: 3, n: 1 },
  ]);

  it("divides whole weeks by their number", () => {
    const r = referenceAverage(brews, 2);
    expect(r.weekday).toEqual([4, 0, 0, 0.5, 0, 0, 0]);
    expect(r.weekdayFull).toEqual(r.weekday);
    expect([r.hour[9], r.hour[10], r.hour[15], r.total]).toEqual([3, 0.5, 1, 4.5]);
  });

  it("stops at the cutoff but keeps whole days apart", () => {
    const r = referenceAverage(brews, 2, 12 * 60);
    expect(r.weekday).toEqual([3, 0, 0, 0, 0, 0, 0]);
    expect(r.weekdayFull).toEqual([4, 0, 0, 0.5, 0, 0, 0]);
    expect([r.hour[9], r.hour[10], r.hour[15], r.total]).toEqual([3, 0, 0, 3]);
  });

  it("excludes the cutoff minute", () => {
    const thursday = 3 * MINUTES_PER_DAY + 630;
    expect(referenceAverage(brews, 2, thursday).weekday[3]).toBe(0);
    expect(referenceAverage(brews, 2, thursday + 1).weekday[3]).toBe(0.5);
  });
});

describe("quarterProfile", () => {
  const brews: OverlaidBrew[] = [
    [9 * 60 + 14, 10],
    [MINUTES_PER_DAY + 9 * 60 + 15, 20],
    [5 * MINUTES_PER_DAY + 9 * 60, 100],
    [6 * 60, 10],
  ];

  it("averages over workdays and folds the quiet hours", () => {
    const p = quarterProfile(brews, 4)!;
    expect(p.slots).toHaveLength(40);
    expect([p.slots[4], p.slots[5], p.outside]).toEqual([0.5, 1, 0.25]);
  });

  it("needs four weeks", () => {
    expect(quarterProfile(brews, 3)).toBeNull();
  });
});
