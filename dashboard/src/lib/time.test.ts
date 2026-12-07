import { describe, expect, it } from "vitest";
import { bucketBrews, byHour, dayHourGrid, statusSegments, weekdayHourGrid } from "./aggregate";
import {
  addMonths,
  isoWeekLabel,
  localParts,
  midnightUtc,
  mondayOfIsoWeek,
  offsetSeconds,
  periodOf,
  shiftAnchor,
  startOfWeek,
} from "./time";

const utc = (iso: string) => Date.parse(iso) / 1000;

// 2026 transitions: CET->CEST on 29 March at 01:00 UTC, CEST->CET on 25 October at 01:00 UTC.
describe("Paris offsets", () => {
  it("switches at the October change", () => {
    expect(offsetSeconds(utc("2026-10-25T00:59:59Z"))).toBe(7200);
    expect(offsetSeconds(utc("2026-10-25T01:00:00Z"))).toBe(3600);
  });
  it("switches at the March change", () => {
    expect(offsetSeconds(utc("2026-03-29T00:59:59Z"))).toBe(3600);
    expect(offsetSeconds(utc("2026-03-29T01:00:00Z"))).toBe(7200);
  });
});

describe("day and hour bucketing across the October change", () => {
  it("puts late UTC evenings on the next Paris day only in summer time", () => {
    expect(localParts(utc("2026-10-24T22:30:00Z")).date).toBe("2026-10-25"); // 00:30 CEST
    expect(localParts(utc("2026-10-25T22:30:00Z")).date).toBe("2026-10-25"); // 23:30 CET
    expect(localParts(utc("2026-10-25T23:30:00Z")).date).toBe("2026-10-26"); // 00:30 CET
  });
  it("folds the repeated 02:00 hour into one bucket", () => {
    const first = localParts(utc("2026-10-25T00:30:00Z"));
    const second = localParts(utc("2026-10-25T01:30:00Z"));
    expect([first.hour, first.minute]).toEqual([2, 30]);
    expect([second.hour, second.minute]).toEqual([2, 30]);
    expect(localParts(utc("2026-10-25T02:30:00Z")).hour).toBe(3);
  });
  it("gives 25 October 25 hours of UTC time", () => {
    expect(midnightUtc("2026-10-25")).toBe(utc("2026-10-24T22:00:00Z"));
    expect(midnightUtc("2026-10-26")).toBe(utc("2026-10-25T23:00:00Z"));
    const p = periodOf("day", "2026-10-25");
    expect(p.end - p.start).toBe(25 * 3600);
  });
  it("gives 29 March 23 hours of UTC time", () => {
    expect(midnightUtc("2026-03-29")).toBe(utc("2026-03-28T23:00:00Z"));
    expect(midnightUtc("2026-03-30")).toBe(utc("2026-03-29T22:00:00Z"));
  });
  it("counts brews into the right Paris days and hours", () => {
    const rows = [
      { ts: utc("2026-10-24T21:59:00Z"), code: 3, n: 1 }, // Sat 23:59 CEST
      { ts: utc("2026-10-24T22:00:00Z"), code: 3, n: 1 }, // Sun 00:00 CEST
      { ts: utc("2026-10-25T00:30:00Z"), code: 2, n: 1 }, // Sun 02:30 CEST
      { ts: utc("2026-10-25T01:30:00Z"), code: 2, n: 2 }, // Sun 02:30 CET
      { ts: utc("2026-10-25T22:59:00Z"), code: 0x2d, n: 1 }, // Sun 23:59 CET
      { ts: utc("2026-10-25T23:00:00Z"), code: 3, n: 1 }, // Mon 00:00 CET
    ];
    const days = bucketBrews(rows, "2026-10-24", "2026-10-27", "day");
    expect(days.map((d) => [d.date, d.total])).toEqual([
      ["2026-10-24", 1],
      ["2026-10-25", 5],
      ["2026-10-26", 1],
    ]);
    expect(days[1]).toMatchObject({ coffee: 1, espresso: 3, other: 1 });

    const grid = weekdayHourGrid(rows);
    expect(grid[5]![23]).toBe(1);
    expect(grid[6]![0]).toBe(1);
    expect(grid[6]![2]).toBe(3);
    expect(grid[6]![23]).toBe(1);
    expect(grid[0]![0]).toBe(1);
    expect(byHour(grid).reduce((a, b) => a + b)).toBe(7);

    const month = dayHourGrid(rows, "2026-10-01", "2026-11-01");
    expect(month.dates).toHaveLength(31);
    expect(month.cells[24]![2]).toBe(3);
    expect(month.cells[25]![0]).toBe(1);
  });
  it("buckets by Monday-started weeks", () => {
    const rows = [
      { ts: utc("2026-10-25T21:00:00Z"), code: 3, n: 1 }, // Sun 25 Oct, 22:00 CET
      { ts: utc("2026-10-25T23:30:00Z"), code: 3, n: 1 }, // Mon 26 Oct, 00:30 CET
    ];
    const weeks = bucketBrews(rows, "2026-10-21", "2026-11-02", "week");
    expect(weeks.map((w) => [w.date, w.total])).toEqual([
      ["2026-10-19", 1],
      ["2026-10-26", 1],
    ]);
  });
});

describe("calendar helpers", () => {
  it("starts weeks on Monday", () => {
    expect(startOfWeek("2026-12-06")).toBe("2026-11-30"); // Sunday
    expect(startOfWeek("2026-11-30")).toBe("2026-11-30");
  });
  it("round-trips ISO week labels", () => {
    expect(isoWeekLabel("2026-12-06")).toBe("2026-W49");
    expect(mondayOfIsoWeek("2026-W49")).toBe("2026-11-30");
    expect(isoWeekLabel("2027-01-01")).toBe("2026-W53");
    expect(mondayOfIsoWeek("2026-W53")).toBe("2026-12-28");
    expect(mondayOfIsoWeek("2027-W53")).toBeNull();
  });
  it("shifts periods", () => {
    expect(shiftAnchor("week", "2026-12-06", -1)).toBe("2026-11-23");
    expect(shiftAnchor("month", "2026-12-06", 1)).toBe("2027-01-01");
    expect(addMonths("2026-01-31", 1)).toBe("2026-02-01");
    const week = periodOf("week", "2026-10-28");
    expect([week.first, week.next]).toEqual(["2026-10-26", "2026-11-02"]);
  });
});

describe("status segments", () => {
  it("clips to the window and to now, carrying the state from before it", () => {
    const segs = statusSegments(
      [
        { ts: 50, status: "connected" },
        { ts: 150, status: "away" },
        { ts: 160, status: "away" },
        { ts: 300, status: "connected" },
      ],
      100,
      400,
      350,
    );
    expect(segs).toEqual([
      { from: 100, to: 150, status: "connected" },
      { from: 150, to: 300, status: "away" },
      { from: 300, to: 350, status: "connected" },
    ]);
  });
  it("keeps each step of a care programme as its own segment", () => {
    const segs = statusSegments(
      [
        { ts: 0, status: "connected" },
        { ts: 100, status: "care" },
        { ts: 820, status: "descaling" },
        { ts: 2500, status: "cleaning" },
        { ts: 3100, status: "connected" },
      ],
      0,
      4000,
      3200,
    );
    expect(segs.map((s) => [s.from, s.status])).toEqual([
      [0, "connected"],
      [100, "care"],
      [820, "descaling"],
      [2500, "cleaning"],
      [3100, "connected"],
    ]);
  });
});
