import { describe, expect, it } from "vitest";
import { gapDates, gapText, recordingGaps } from "./incomplete";
import { allGaps, countedSpans, machineCount, rinsesByDate, rinsesOver, type CountedBrew, type Snapshot } from "./snapshots";
import { midnightUtc } from "./time";

const at = (date: string, h = 0, m = 0) => midnightUtc(date) + h * 3600 + m * 60;
const [ESPRESSO, COFFEE] = [0x02, 0x03];

function snap(ts: number, espresso: number, coffee: number, rinses = 0): Snapshot {
  return { ts, total: 1000 + espresso + coffee, counters: { [ESPRESSO]: espresso, [COFFEE]: coffee }, care: [1, 0, 1, 0, rinses, 0] };
}
const brew = (ts: number | null, total: number, code = COFFEE, n = 1): CountedBrew => ({ ts, code, n, total });

describe("countedSpans", () => {
  it("finds nothing missing on a day that is stored in full", () => {
    const [span, ...rest] = countedSpans(
      [snap(at("2026-09-07"), 10, 10, 50), snap(at("2026-09-08"), 11, 12, 54)],
      [brew(at("2026-09-07", 9), 1021), brew(at("2026-09-07", 10), 1022, ESPRESSO), brew(at("2026-09-07", 11), 1023)],
    );
    expect(rest).toEqual([]);
    expect(span).toMatchObject({ first: "2026-09-07", last: "2026-09-07", whole: true, counted: 3, difference: [], rinses: 4, gap: null });
  });

  it("names the missing brews and when they were made", () => {
    const [span] = countedSpans(
      [snap(at("2026-11-13"), 10, 10), snap(at("2026-11-14"), 11, 13)],
      [brew(at("2026-11-13", 9, 23), 1021), brew(at("2026-11-13", 14, 18), 1024)],
    );
    expect(span!.gap).toEqual({
      from: at("2026-11-13", 9, 23),
      to: at("2026-11-13", 14, 18),
      missing: 2,
      products: [{ code: ESPRESSO, n: 1 }, { code: COFFEE, n: 1 }],
    });
    expect(gapText(span!.gap!)).toBe("2 brews (Espresso, Coffee) between 09:23 and 14:18 on 13 Nov");
  });

  it("does not name the missing brews when a stored product was not counted", () => {
    const [span] = countedSpans([snap(at("2026-09-07"), 0, 0), snap(at("2026-09-08"), 0, 3)], [brew(at("2026-09-07", 9), 1001, ESPRESSO)]);
    expect(span!.difference).toEqual([{ code: ESPRESSO, n: -1 }, { code: COFFEE, n: 3 }]);
    expect(gapText(span!.gap!)).toBe("2 brews between 09:00 and 23:59 on 7 Sept");
  });

  it("keeps brews missing up to midnight off the next day", () => {
    const [span] = countedSpans([snap(at("2026-09-10"), 0, 0), snap(at("2026-09-11"), 0, 3)], [brew(at("2026-09-10", 16, 59), 1001)]);
    expect([...gapDates([span!.gap!])]).toEqual(["2026-09-10"]);
    expect(gapText(span!.gap!)).toBe("2 brews (2 × Coffee) between 16:59 and 23:59 on 10 Sept");
  });

  it("counts catch-up rows that share a total, and doubles, by their rows", () => {
    const morning = at("2026-09-08", 8);
    const [span] = countedSpans(
      [snap(at("2026-09-08"), 0, 0), snap(at("2026-09-09"), 1, 3)],
      [brew(morning, 1003, COFFEE, 2), brew(morning, 1003, ESPRESSO), brew(null, 1004)],
    );
    expect(span!.gap).toBeNull();
  });

  it("places a brew by its total, or by its time when the board had no total yet", () => {
    const snapshots = [snap(at("2026-08-14"), 0, 0), snap(at("2026-08-15"), 0, 1), snap(at("2026-08-16"), 0, 2)];
    // Made before midnight and noticed after it; the counter had it before midnight.
    const spans = countedSpans(snapshots, [brew(at("2026-08-15", 0, 5), 1001), brew(at("2026-08-15", 9), 1)]);
    expect(spans.map((s) => s.difference)).toEqual([[], []]);
  });

  it("joins days around a missing midnight, and does not split a day at a restart", () => {
    const spans = countedSpans(
      [snap(at("2026-09-07"), 0, 0), snap(at("2026-09-07", 12), 0, 1), snap(at("2026-09-08", 10), 0, 2, 9), snap(at("2026-09-09"), 0, 3, 9), snap(at("2026-09-10"), 0, 3, 11)],
      [],
    );
    expect(spans.map((s) => [s.first, s.last, s.whole, s.counted])).toEqual([
      ["2026-09-07", "2026-09-08", true, 3],
      ["2026-09-09", "2026-09-09", true, 0],
    ]);
    expect(rinsesByDate(spans)).toEqual(new Map([["2026-09-09", 2]]));
  });

  it("does not compare across a counter that went back", () => {
    const spans = countedSpans([snap(at("2026-09-07"), 50, 50), snap(at("2026-09-08"), 0, 1), snap(at("2026-09-09"), 0, 2)], []);
    expect(spans.map((s) => s.first)).toEqual(["2026-09-08"]);
  });

  it("takes a late midnight tick for midnight, on days of 23 and 25 hours too", () => {
    const spans = countedSpans([snap(at("2026-10-25") + 900, 0, 0, 1), snap(at("2026-10-26") + 60, 0, 0, 5)], []);
    expect(spans[0]).toMatchObject({ first: "2026-10-25", last: "2026-10-25", whole: true, from: at("2026-10-25"), to: at("2026-10-26"), rinses: 4 });
  });
});

describe("allGaps", () => {
  const brews = [brew(at("2026-09-10", 16, 59), 1001), brew(at("2026-09-11", 10, 47), 1019), brew(at("2026-11-13", 9), 1500), brew(at("2026-11-13", 14), 1517)];
  const timed = brews.map((b) => ({ ts: b.ts!, total: b.total }));

  it("keeps the guesses without snapshots", () => {
    expect(allGaps(recordingGaps(timed.slice(0, 2)), [])).toEqual([{ from: brews[0]!.ts, to: brews[1]!.ts, missing: 17 }]);
  });

  it("replaces a guess that snapshots cover, over several spans, and keeps the others", () => {
    const spans = countedSpans([snap(at("2026-09-10"), 0, 0), snap(at("2026-09-11"), 0, 11), snap(at("2026-09-12"), 0, 19)], brews.slice(0, 2));
    const gaps = allGaps(recordingGaps([timed[0]!, timed[1]!]).concat(recordingGaps(timed.slice(2))), spans);
    expect(gaps.map((g) => [g.missing, g.products?.length ?? null])).toEqual([[10, 1], [7, 1], [16, null]]);
  });

  it("does not report a guess twice when snapshots only cover its end", () => {
    const spans = countedSpans([snap(at("2026-09-11"), 0, 11), snap(at("2026-09-11", 10, 30), 0, 18)], brews.slice(0, 2));
    expect(spans[0]!.gap?.missing).toBe(7);
    expect(allGaps(recordingGaps(timed.slice(0, 2)), spans).map((g) => g.missing)).toEqual([17]);
  });
});

it("adds up what the machine counted, and its rinses over whole days", () => {
  const spans = countedSpans(
    [snap(at("2026-09-07"), 0, 0, 10), snap(at("2026-09-08"), 0, 2, 13), snap(at("2026-09-09"), 1, 4, 18), snap(at("2026-09-09", 12), 1, 5, 30)],
    [brew(at("2026-09-07", 9), 1001), brew(at("2026-09-07", 10), 1002), brew(at("2026-09-08", 9), 1003), brew(at("2026-09-08", 10), 1004)],
  );
  expect(machineCount(spans)).toEqual({ first: "2026-09-07", last: "2026-09-09", counted: 6, missing: 2, rinsesPerDay: 4 });
  expect(machineCount([])).toBeNull();
  const rinses = rinsesByDate(spans);
  expect(rinsesOver(rinses, "2026-09-07", 2)).toBe(8);
  expect(rinsesOver(rinses, "2026-09-07", 3)).toBeNull();
});
