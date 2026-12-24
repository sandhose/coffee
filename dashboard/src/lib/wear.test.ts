import { describe, expect, it } from "vitest";
import { CARE_CLEANING, CARE_DESCALING } from "./products";
import { PACE_DAYS, rangeText, serviceWear, type WearInput, type WearReading } from "./wear";

const DAY = 86_400;
const START = 1000;

/** A cleaning at brew 1000 on day 0, then 10 brews a day for `days`. */
function input(days: number, readings: Partial<WearReading>[], over: Partial<WearInput> = {}): WearInput {
  return {
    readings: readings.map((r) => ({ ts: ((r.total! - START) / 10) * DAY + 1, kind: "cleaning", value: 0, total: START, ...r })),
    care: [{ ts: 0, code: CARE_CLEANING, total: START }],
    brews: Array.from({ length: days }, (_, d) => ({ ts: (d + 1) * DAY, n: 10, total: START + (d + 1) * 10 })),
    paceUntil: PACE_DAYS * DAY,
    ...over,
  };
}

/** What a machine with an interval of `interval` brews reports when read after every brew. */
function machine(interval: number, step: number, upTo: number, round: (x: number) => number): Partial<WearReading>[] {
  const readings: Partial<WearReading>[] = [];
  for (let n = 0; n <= upTo; n++) {
    const value = round((100 * n) / interval / step) * step;
    if (value !== readings.at(-1)?.value) readings.push({ value, total: START + n });
  }
  return readings;
}

describe("serviceWear", () => {
  it("knows nothing without a reading of that service", () => {
    expect(serviceWear("cleaning", input(3, []))).toBeNull();
    expect(serviceWear("descaling", input(3, [{ value: 10, total: 1018 }]))).toBeNull();
  });

  it("counts the brews since the last programme of that kind", () => {
    const both = input(3, [{ value: 10, total: 1018 }, { value: 10, total: 1018, kind: "descaling" }], {
      care: [{ ts: 0, code: CARE_CLEANING, total: START }, { ts: DAY, code: CARE_DESCALING, total: START + 10 }],
    });
    expect(serviceWear("cleaning", both)).toMatchObject({ percent: 10, brewsSince: 30 });
    expect(serviceWear("descaling", both)).toMatchObject({ percent: 10, brewsSince: 20 });
    expect(serviceWear("cleaning", { ...both, care: [] })).toEqual({ kind: "cleaning", percent: 10, brewsSince: null, left: null });
  });

  it("drops a reading that a programme overtook, except a 0", () => {
    const care = [{ ts: 5 * DAY, code: CARE_CLEANING, total: 1050 }];
    expect(serviceWear("cleaning", input(6, [{ value: 20, total: 1036 }], { care }))).toBeNull();
    expect(serviceWear("cleaning", input(6, [{ value: 0, total: 1036 }], { care }))).toMatchObject({ percent: 0, brewsSince: 10, left: null });
  });

  it("makes no forecast from the first step, nor once it is due", () => {
    expect(serviceWear("cleaning", input(3, [{ value: 0 }, { value: 10, total: 1018 }]))!.left).toBeNull();
    expect(serviceWear("cleaning", input(20, [{ value: 0 }, { value: 100, total: 1180 }]))).toMatchObject({ percent: 100, left: null });
  });

  it.each([
    ["down", Math.floor],
    ["to the nearest", Math.round],
    ["up", Math.ceil],
  ])("has the real end in its range at every step of 10 rounded %s", (_, round) => {
    for (let days = 5; days < 16; days++) {
      const wear = serviceWear("cleaning", input(days, machine(180, 10, days * 10, round)))!;
      const [from, to] = wear.left!.brews;
      expect(from).toBeLessThanOrEqual(180 - days * 10);
      expect(to).toBeGreaterThanOrEqual(180 - days * 10);
      const perDay = (days * 10) / PACE_DAYS;
      expect(wear.left!.days).toEqual([from / perDay, to / perDay]);
    }
  });

  it("narrows with the readings, and more with smaller steps", () => {
    const width = (days: number, step: number) => {
      const [from, to] = serviceWear("cleaning", input(days, machine(180, step, days * 10, Math.floor)))!.left!.brews;
      return to - from;
    };
    expect(width(15, 10)).toBeLessThan(width(6, 10));
    expect(width(6, 1)).toBeLessThan(15);
  });

  it("makes no forecast when a programme went unrecorded", () => {
    expect(serviceWear("cleaning", input(9, [{ value: 40, total: 1070 }, { value: 0, total: 1075 }, { value: 10, total: 1090 }]))).toMatchObject({
      percent: 10,
      left: null,
    });
  });

  it("falls back to the latest reading when the percentage does not grow evenly", () => {
    const uneven = [{ value: 0 }, { value: 40, total: 1010 }, { value: 50, total: 1100 }];
    const [from, to] = serviceWear("cleaning", input(10, uneven))!.left!.brews;
    expect(from).toBeCloseTo(100 / 0.6 - 100);
    expect(to).toBeCloseTo(100 / 0.4 - 100);
  });

  it("gives no days without a recent brew", () => {
    const idle = input(9, machine(180, 10, 90, Math.floor), { paceUntil: 400 * DAY });
    expect(serviceWear("cleaning", idle)!.left).toMatchObject({ days: null });
  });
});

it("words a range by how far its ends are apart", () => {
  expect(rangeText([60.4, 149.6], "brew")).toBe("60 to 150 brews");
  expect(rangeText([88, 95], "brew")).toBe("about 92 brews");
  expect(rangeText([0.2, 12], "brew")).toBe("at most 12 brews");
  expect(rangeText([0.6, 1.2], "day")).toBe("about 1 day");
  expect(rangeText([0, 0.4], "day")).toBe("less than 1 day");
});
