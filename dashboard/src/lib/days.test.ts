import { describe, expect, it } from "vitest";
import { midnightUtc } from "./time";
import { buildDays, byMonth, byWeek, extremeWeeks, workdayAverage, type DayEvent } from "./days";

const MEDIANS = new Map([[0x0d, 250]]);

function ev(date: string, code = 0x03, extra: Partial<DayEvent> = {}): DayEvent {
  return { ts: midnightUtc(date) + 36_000, code, n: 1, volume_ml: 100, machine: 1, ...extra };
}

describe("buildDays", () => {
  it("keeps empty days and flags today", () => {
    const days = buildDays([ev("2026-08-09"), ev("2026-08-11")], "2026-08-12", 1, MEDIANS, new Set());
    expect(days.map((d) => [d.date, d.brews])).toEqual([
      ["2026-08-09", 1],
      ["2026-08-10", 0],
      ["2026-08-11", 1],
      ["2026-08-12", 0],
    ]);
    expect(days.map((d) => d.incomplete)).toEqual([false, false, false, false]);
    expect(days[3]!.today).toBe(true);
    expect(days[0]!.weekend).toBe(true);
  });

  it("counts cups, shots, volume, loaner and care", () => {
    const [d] = buildDays(
      [
        ev("2026-09-01", 0x12),
        ev("2026-09-01", 0x30),
        ev("2026-09-01", 0x0d, { volume_ml: null }),
        ev("2026-09-01", 0x02, { machine: 5 }),
        ev("2026-09-01", 0x80),
        ev("2026-09-01", 0x80),
      ],
      "2026-09-01",
      1,
      MEDIANS,
      new Set(),
    );
    expect(d).toMatchObject({ brews: 4, cups: 5, shots: 5, poured: { recorded: 300, estimated: 250 }, volumeKnown: 3, loaner: true, care: [0x80] });
  });

  it("marks the days with missing brews", () => {
    const days = buildDays([ev("2026-09-01"), ev("2026-09-04")], "2026-09-04", 1, MEDIANS, new Set(["2026-09-02", "2026-09-03"]));
    expect(days.filter((d) => d.incomplete).map((d) => d.date)).toEqual(["2026-09-02", "2026-09-03"]);
  });
});

describe("periods", () => {
  const events = ["2026-08-09", "2026-08-10", "2026-08-10", "2026-08-17", "2026-08-24", "2026-09-01"].map((d) => ev(d));
  const days = buildDays(events, "2026-09-02", 1, MEDIANS, new Set());

  it("averages workdays from the first Monday, without today", () => {
    expect(workdayAverage(days)).toEqual({ mean: 5 / 17, days: 17 });
  });

  it("splits weeks and months and picks among complete weeks", () => {
    const weeks = byWeek(days);
    expect(weeks.map((w) => [w.key, w.brews, w.partial])).toEqual([
      ["2026-08-03", 1, true],
      ["2026-08-10", 2, false],
      ["2026-08-17", 1, false],
      ["2026-08-24", 1, false],
      ["2026-08-31", 1, true],
    ]);
    expect(extremeWeeks(weeks).best?.key).toBe("2026-08-10");
    expect(extremeWeeks(weeks).worst?.key).toBe("2026-08-17");
    expect(byMonth(days).map((m) => [m.key, m.brews, m.partial])).toEqual([
      ["2026-08-01", 5, true],
      ["2026-09-01", 1, true],
    ]);
  });
});
