import { describe, expect, it } from "vitest";
import { median, perWorkday, periodStats, wallClock, windowStart, type TimedCount } from "./periods";

const paris = (date: string, clock: string) => {
  const [h, m, s = 0] = clock.split(":").map(Number);
  return wallClock(date, h! * 3600 + m! * 60 + s);
};
const brew = (date: string, clock: string, n = 1): TimedCount => ({ ts: paris(date, clock), n });

describe("wallClock", () => {
  it("keeps the clock time across both offset changes", () => {
    expect(wallClock("2026-10-25", 9 * 3600)).toBe(Date.parse("2026-10-25T08:00:00Z") / 1000);
    expect(wallClock("2026-03-29", 9 * 3600)).toBe(Date.parse("2026-03-29T07:00:00Z") / 1000);
    expect(wallClock("2026-12-24", 0)).toBe(Date.parse("2026-12-23T23:00:00Z") / 1000);
  });
});

describe("median", () => {
  it("averages the middle two of an even list", () => {
    expect(median([])).toBeNull();
    expect(median([9, 1, 5])).toBe(5);
    expect(median([1, 2, 10, 4])).toBe(3);
  });
});

describe("periodStats", () => {
  const now = paris("2026-12-24", "14:00"); // Thursday

  it("compares today with the same weekday up to the same time", () => {
    const brews = [
      brew("2026-12-24", "09:00"),
      brew("2026-12-24", "14:00"),
      brew("2026-12-17", "10:00", 5),
      brew("2026-12-17", "14:00", 1),
      brew("2026-12-17", "14:00:01", 50),
      brew("2026-12-10", "10:00", 8),
      brew("2026-12-16", "10:00", 99),
    ];
    const { today } = periodStats(brews, now);
    expect(today.count).toBe(2);
    // Eight Thursdays: 6, 8 and six without brews.
    expect(today.reference).toEqual({ count: 0, until: null, periods: 8 });
    expect(today.spark).toHaveLength(14);
    expect(today.spark.at(-1)).toEqual({ first: "2026-12-24", last: "2026-12-24", count: 2 });
    expect(today.spark.at(-8)).toEqual({ first: "2026-12-17", last: "2026-12-17", count: 56 });
  });

  it("stops last week and last month at the same point", () => {
    const brews = [
      brew("2026-12-21", "08:00", 3),
      brew("2026-12-14", "08:00", 4),
      brew("2026-12-17", "13:59", 2),
      brew("2026-12-18", "08:00", 100),
      brew("2026-11-01", "08:00", 7),
      brew("2026-11-24", "13:00", 1),
      brew("2026-11-24", "15:00", 100),
    ];
    const { week, month } = periodStats(brews, now);
    expect(week.count).toBe(3);
    expect(week.reference).toEqual({ count: 6, until: "2026-12-17", periods: 1 });
    expect(week.spark).toHaveLength(12);
    expect(month.count).toBe(109);
    expect(month.reference).toEqual({ count: 8, until: "2026-11-24", periods: 1 });
  });

  it("starts the months at the first full week", () => {
    const { month } = periodStats([brew("2026-08-09", "12:00", 5), brew("2026-08-10", "12:00", 2)], now);
    expect(month.spark.map((p) => [p.first, p.last, p.count])).toEqual([
      ["2026-08-10", "2026-08-31", 2],
      ["2026-09-01", "2026-09-30", 0],
      ["2026-10-01", "2026-10-31", 0],
      ["2026-11-01", "2026-11-30", 0],
      ["2026-12-01", "2026-12-24", 0],
    ]);
  });

  it("compares a day the previous month does not have with all of that month", () => {
    const { month } = periodStats([brew("2026-11-30", "20:00", 4)], paris("2026-12-31", "10:00"));
    expect(month.reference).toEqual({ count: 4, until: "2026-11-30", periods: 1 });
  });

  it("has no reference before there is a comparable period", () => {
    const stats = periodStats([], paris("2026-08-13", "10:00"));
    expect([stats.today.reference, stats.week.reference, stats.month.reference]).toEqual([null, null, null]);
    expect(stats.month.spark).toHaveLength(1);
  });

  it("loads far enough back for every comparison", () => {
    expect(windowStart("2026-12-24")).toBe("2026-08-10");
    expect(windowStart("2027-06-15")).toBe("2027-01-01");
  });
});

describe("perWorkday", () => {
  it("averages Monday to Friday of full weeks only", () => {
    const brews = [
      brew("2026-08-10", "09:00", 30),
      brew("2026-08-14", "09:00", 20),
      brew("2026-08-15", "09:00", 99),
      brew("2026-08-17", "09:00", 99),
    ];
    expect(perWorkday(brews, "2026-08-19")).toBe(10);
    expect(perWorkday(brews, "2026-08-14")).toBeNull();
  });
});
