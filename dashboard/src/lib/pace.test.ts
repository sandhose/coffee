import { describe, expect, it } from "vitest";
import {
  hourPaces,
  hourly,
  paceOf,
  paceWindow,
  projectAt,
  raceLanes,
  referenceDays,
  ticksUpTo,
  toDays,
  usualAt,
  usualTimeOf,
  verdictOf,
  weekPaces,
  type PaceDay,
} from "./pace";
import { addDays } from "./time";

/** `n` brews every 10 minutes from 09:00. */
const day = (date: string, n: number): PaceDay => ({ date, incomplete: false, minutes: Array.from({ length: n }, (_, i) => 540 + i * 10) });

/** Consecutive days ending the day before `date`, `n` brews each. */
const history = (date: string, length: number, n: number) =>
  Array.from({ length }, (_, i) => day(addDays(date, i - length), n));

describe("toDays", () => {
  it("keeps empty days, expands n and sorts by the real time", () => {
    const days = toDays(
      [
        { date: "2026-12-02", minute: 1290, n: 1 },
        { date: "2026-12-02", minute: 350, n: 2 },
        { date: "2026-12-05", minute: 600, n: 1 },
      ],
      "2026-12-01",
      "2026-12-04",
      new Set(["2026-12-03"]),
    );
    expect(days).toEqual([
      { date: "2026-12-01", minutes: [], incomplete: false },
      { date: "2026-12-02", minutes: [350, 350, 1290], incomplete: false },
      { date: "2026-12-03", minutes: [], incomplete: true },
    ]);
  });
});

describe("referenceDays", () => {
  it("takes the 12 previous same weekdays, without the day itself or later ones", () => {
    const days = [...history("2026-12-24", 200, 1), day("2026-12-24", 1), day("2026-12-31", 1)];
    const dates = referenceDays(days, "2026-12-24").map((d) => d.date);
    expect(dates).toHaveLength(12);
    expect(dates[0]).toBe("2026-12-17");
    expect(dates.at(-1)).toBe("2026-10-01");
  });
  it("skips incomplete days", () => {
    const days = history("2026-12-04", 120, 1).map((d) => ({ ...d, incomplete: d.date === "2026-11-13" }));
    const dates = referenceDays(days, "2026-12-04").map((d) => d.date);
    expect(dates).toHaveLength(11);
    expect(dates).not.toContain("2026-11-13");
  });
  it("starts at the first full week", () => {
    const dates = referenceDays(history("2026-08-24", 60, 1), "2026-08-24").map((d) => d.date);
    expect(dates).toEqual(["2026-08-17", "2026-08-10"]);
  });
});

describe("paceOf", () => {
  const days = [...history("2026-12-24", 84, 12), day("2026-12-24", 12)];

  it("counts up to the minute only", () => {
    const pace = paceOf(days, "2026-12-24", 595);
    expect(pace).toMatchObject({ count: 6, done: false, usual: { low: 6, mid: 6, high: 6 }, usualTotal: { mid: 12 } });
    expect(pace.expected.mid).toBeCloseTo(12);
  });
  it("compares at the real time in the early hours", () => {
    expect(paceOf(days, "2026-12-24", 60)).toMatchObject({ minute: 60, from: 480, to: 1200, count: 0, usual: { mid: 0 } });
  });
  it("widens the window to hold early and late brews", () => {
    expect(paceWindow([{ date: "2026-12-23", incomplete: false, minutes: [350, 1210] }])).toEqual([300, 1260]);
  });
  it("expects nothing more once the day is over", () => {
    const pace = paceOf([...history("2026-12-24", 84, 12), day("2026-12-24", 3)], "2026-12-24", 1400);
    expect(pace).toMatchObject({ done: true, count: 3, expected: { low: 3, mid: 3, high: 3 } });
  });
  it("survives a day without history", () => {
    expect(paceOf([], "2026-08-10", 700)).toMatchObject({ count: 0, reference: [], expected: { mid: 0 } });
  });
});

describe("projectAt", () => {
  const reference = history("2026-12-24", 84, 40).filter((_, i) => i % 7 === 0);
  it("adds less than usual on a slow day, but not in proportion", () => {
    const at = 700; // the reference has 17 brews by then and 23 to come
    const slow = projectAt(reference, 2, at, 1440).mid - 2;
    expect(slow).toBeLessThan(23);
    expect(slow).toBeGreaterThan((23 * 2) / 17);
  });
  it("starts from the current count", () => {
    expect(projectAt(reference, 5, 700, 700)).toEqual({ low: 5, mid: 5, high: 5 });
  });
});

describe("verdictOf", () => {
  it("treats the quartiles as normal", () => {
    const usual = { low: 2, mid: 4, high: 6 };
    expect([1, 2, 6, 7].map((n) => verdictOf(n, usual))).toEqual(["below", "usual", "usual", "above"]);
  });
  it("finds nothing unusual in an empty early morning", () => {
    expect(verdictOf(0, usualAt([day("2026-12-13", 5)], 480))).toBe("usual");
  });
});

describe("usualTimeOf", () => {
  const reference = [day("2026-12-17", 10), day("2026-12-10", 10)];
  it("finds when the median day reached a count", () => {
    expect(usualTimeOf(reference, 3)).toBe(560);
  });
  it("has no answer for zero or for more than a median day", () => {
    expect(usualTimeOf(reference, 0)).toBeNull();
    expect(usualTimeOf(reference, 11)).toBeNull();
  });
});

describe("hours", () => {
  it("counts each brew in its own hour", () => {
    const counts = hourly([350, 539, 540, 1200], 300, 1260);
    expect([counts[0], counts[3], counts[4], counts.at(-1)]).toEqual([1, 1, 1, 1]);
  });
  it("averages the reference and marks the current hour", () => {
    const hours = hourPaces(paceOf([day("2026-12-10", 12), day("2026-12-17", 6), day("2026-12-24", 7)], "2026-12-24", 605));
    expect(hours[1]).toMatchObject({ hour: 9, count: 6, mean: 6, state: "past" });
    expect(hours[2]).toMatchObject({ hour: 10, count: 1, mean: 3, state: "current" });
    expect(hours[3]!.state).toBe("future");
    expect(hours.reduce((a, h) => a + h.mean, 0)).toBe(9);
  });
});

describe("weekPaces", () => {
  it("closes past days and leaves later ones without a count", () => {
    const week = weekPaces([...history("2026-12-24", 90, 12), day("2026-12-24", 12)], "2026-12-23", 595);
    expect(week.map((d) => d.state)).toEqual(["past", "past", "current", "future", "future", "future", "future"]);
    expect(week.map((d) => d.pace.count)).toEqual([12, 12, 6, 0, 0, 0, 0]);
    expect(week[6]!.pace.usualTotal.mid).toBe(12);
  });
});

describe("raceLanes", () => {
  it("adds the busiest day unless it is already listed", () => {
    const days = history("2026-12-24", 84, 5);
    const pace = paceOf(days, "2026-12-24", 555);
    expect(raceLanes(days, pace).map((l) => l.date)).toEqual(["2026-12-23", "2026-12-17", "2026-12-10", "2026-12-03"]);
    const busy = days.map((d) => (d.date === "2026-11-05" ? day(d.date, 30) : d));
    const lanes = raceLanes(busy, paceOf(busy, "2026-12-24", 555));
    expect(lanes.at(-1)).toMatchObject({ key: "busiest", date: "2026-11-05", count: 2, total: 30 });
  });
});

describe("ticksUpTo", () => {
  it("covers the maximum with few round steps", () => {
    expect(ticksUpTo(0)).toEqual([0, 1]);
    expect(ticksUpTo(11.2)).toEqual([0, 5, 10, 15]);
    expect(ticksUpTo(73)).toEqual([0, 20, 40, 60, 80]);
  });
});
