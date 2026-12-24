import { describe, expect, it } from "vitest";
import { midnightUtc } from "@/lib/time";
import type { EventItem } from "@/lib/types/event";
import { NO_FILTER, applyFilter, binByTime, gapsIn, hourRange, median, summarize, swarm, toEntries } from "./model";

const START = midnightUtc("2026-12-17");
const event = (second: number, code: number, more: Partial<EventItem> = {}): EventItem => ({
  ts: START + second,
  exact: true,
  code,
  name: "",
  care: code >= 128,
  n: 1,
  approx: false,
  volumeMl: 100,
  strengthBeans: null,
  durationS: 40,
  loaner: false,
  ...more,
});

describe("toEntries", () => {
  it("gives simultaneous events of one product distinct, stable ids", () => {
    const events = [event(0, 3), event(0, 3), event(0, 2)];
    const ids = toEntries(events).map((e) => e.id);
    expect(new Set(ids).size).toBe(3);
    expect(toEntries([...events, event(60, 3)]).slice(0, 3).map((e) => e.id)).toEqual(ids);
  });

  it("counts cups per product", () => {
    const cups = (code: number, n = 1) => toEntries([event(0, code, { n })])[0]!.cups;
    expect([cups(0x03), cups(0x13), cups(0x12, 2), cups(0x30), cups(0x80)]).toEqual([1, 2, 4, 1, 0]);
  });

  it("drops a coffee's truncated duration but keeps hot water's", () => {
    const duration = (code: number, durationS: number) => toEntries([event(0, code, { durationS })])[0]!.fullDurationS;
    expect([duration(0x02, 2), duration(0x02, 15), duration(0x0d, 11)]).toEqual([null, 15, 11]);
  });
});

it("filters by kind and approximate time together", () => {
  const entries = toEntries([event(0, 3), event(1, 3, { approx: true }), event(2, 2, { approx: true }), event(3, 0x80)]);
  const seconds = (f: Parameters<typeof applyFilter>[1]) => applyFilter(entries, f).map((e) => e.second);
  expect(applyFilter(entries, NO_FILTER)).toBe(entries);
  expect(seconds({ kinds: new Set(["coffee"]), approxOnly: true })).toEqual([1]);
  expect(seconds({ kinds: new Set(["espresso", "care"]), approxOnly: false })).toEqual([2, 3]);
});

it("summarizes brews apart from care and unknown values", () => {
  const s = summarize(
    toEntries([
      event(0, 3, { durationS: 30 }),
      event(1, 0x13, { durationS: 50, volumeMl: 200 }),
      event(2, 2, { durationS: 3, volumeMl: null }),
      event(3, 0x80, { durationS: null, volumeMl: null }),
    ]),
  );
  expect(s).toEqual({ brews: 3, care: 1, cups: 4, volumeMl: 300, volumes: 2, durations: 2, medianS: 40 });
});

it("takes the median", () => {
  expect(median([])).toBeNull();
  expect(median([10, 2, 9])).toBe(9);
});

it("widens the axis only for what falls outside", () => {
  expect(hourRange([])).toEqual([7, 20]);
  expect(hourRange([6 * 3600 + 5, 20 * 3600])).toEqual([6, 21]);
});

it("spreads crowded marks over levels and keeps the others in the middle", () => {
  expect(swarm([0, 100, 200, 350, 5000], 300, 5)).toEqual({ levels: [0, 1, -1, 0, 0], count: 3 });
  expect(swarm([0, 10, 20], 300, 2)).toEqual({ levels: [0, 1, 0], count: 2 });
  expect(swarm([], 300, 5)).toEqual({ levels: [], count: 0 });
});

it("bins by time of day with care last", () => {
  const bins = binByTime(toEntries([event(10, 0x80), event(20, 3), event(1000, 3)]), 900);
  expect(bins.map((b) => [b.from, b.entries.map((e) => e.code)])).toEqual([
    [0, [3, 0x80]],
    [900, [3]],
  ]);
});

it("lists each data gap once", () => {
  expect(gapsIn("2026-09-01", "2026-10-01")).toHaveLength(1);
  expect(gapsIn("2026-12-01", "2026-12-02")).toEqual([]);
});
