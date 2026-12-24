import { describe, expect, it } from "vitest";
import { completeWorkdays, gapDates, gapText, gapsIn, recordingGaps, usualDates, workdayMean } from "./incomplete";
import { midnightUtc } from "./time";

const at = (date: string, h: number, m: number) => midnightUtc(date) + h * 3600 + m * 60;
const [before, after] = [at("2026-09-10", 16, 59), at("2026-09-11", 10, 47)];

describe("recordingGaps", () => {
  it("finds a jump of the counter, whatever the order of the rows", () => {
    const gaps = recordingGaps([{ ts: after, total: 28 }, { ts: before, total: 10 }, { ts: after + 60, total: 1 }]);
    expect(gaps).toEqual([{ from: before, to: after, missing: 17 }]);
    expect([...gapDates(gaps)]).toEqual(["2026-09-10", "2026-09-11"]);
  });

  it("ignores a jump that later records fill", () => {
    const late = Array.from({ length: 19 }, (_, i) => ({ ts: after, total: 11 + i }));
    expect(recordingGaps([{ ts: 0, total: 10 }, { ts: 60, total: 30 }, ...late])).toEqual([]);
  });

  it("ignores small jumps", () => {
    expect(recordingGaps([{ ts: 0, total: 10 }, { ts: 60, total: 15 }])).toEqual([]);
  });
});

it("selects gaps by either of their dates and describes them", () => {
  const overnight = { from: before, to: after, missing: 17 };
  const morning = { from: at("2026-11-13", 9, 23), to: at("2026-11-13", 14, 18), missing: 16 };
  const gaps = [overnight, morning];
  expect(gapsIn(gaps, "2026-09-11", "2026-09-12")).toEqual([overnight]);
  expect(gapsIn(gaps, "2026-09-12", "2026-11-13")).toEqual([]);
  expect(gaps.map(gapText)).toEqual([
    "about 17 brews between 10 Sept 16:59 and 11 Sept 10:47",
    "about 16 brews between 09:23 and 14:18 on 13 Nov",
  ]);
});

it("skips weekends, incomplete days and today", () => {
  const incomplete = new Set(["2026-09-10", "2026-09-11"]);
  expect(completeWorkdays("2026-09-09", "2026-09-15", incomplete)).toEqual(["2026-09-09", "2026-09-14"]);
});

it("averages complete workdays only, those without brews included", () => {
  const brews = new Map([["2026-08-07", 99], ["2026-08-10", 30], ["2026-08-11", 5], ["2026-08-14", 20], ["2026-08-15", 99], ["2026-08-17", 99]]);
  const on = (date: string) => brews.get(date) ?? 0;
  expect(workdayMean("2026-08-01", "2026-08-17", new Set(["2026-08-11"]), on)).toEqual({ mean: 12.5, days: 4 });
  expect(workdayMean("2026-08-01", "2026-08-10", new Set(), on)).toBeNull();
});

it("takes what is usual from complete days on the same weekday", () => {
  const dates = usualDates("2026-12-04", new Set(["2026-11-13"]));
  expect([dates.length, dates[0], dates.at(-1)]).toEqual([11, "2026-11-27", "2026-09-11"]);
  expect(usualDates("2026-08-24", new Set())).toEqual(["2026-08-17", "2026-08-10"]);
});
