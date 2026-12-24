import { describe, expect, it } from "vitest";
import { completeWorkdays, gapDates, gapText, gapsIn, recentWeeksWorkdayMean, recordingGaps } from "./incomplete";
import { midnightUtc } from "./time";

const at = (date: string, h: number, m: number) => midnightUtc(date) + h * 3600 + m * 60;
const [before, after] = [at("2026-09-10", 16, 59), at("2026-09-11", 10, 47)];

describe("recordingGaps", () => {
  it("finds a jump of the counter, whatever the order of the rows", () => {
    const gaps = recordingGaps([{ ts: after, total: 28 }, { ts: before, total: 10 }, { ts: after + 60, total: 1 }]);
    expect(gaps).toEqual([{ from: before, to: after, missing: 17 }]);
    expect([...gapDates(gaps)]).toEqual(["2026-09-10", "2026-09-11"]);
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

it("averages Monday to Friday of full weeks only", () => {
  const brews = new Map([["2026-08-10", 30], ["2026-08-14", 20], ["2026-08-15", 99], ["2026-08-17", 99]]);
  const on = (date: string) => brews.get(date) ?? 0;
  expect(recentWeeksWorkdayMean(12, "2026-08-19", on)).toBe(10);
  expect(recentWeeksWorkdayMean(12, "2026-08-14", on)).toBeNull();
});
