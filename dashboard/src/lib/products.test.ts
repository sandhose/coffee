import { expect, it } from "vitest";
import { cupsOf, fullDuration, recipeMl, shotsOf } from "./products";

const duration = (code: number, durationS: number | null, flags: { partial?: boolean; approx?: boolean } = {}) =>
  fullDuration({ code, durationS, ...flags });

it("counts cups and shots per product", () => {
  expect([0x12, 0x30, 0x0d, 0x03].map(cupsOf)).toEqual([2, 1, 1, 1]);
  expect([0x12, 0x30, 0x0d, 0x03].map(shotsOf)).toEqual([2, 2, 0, 1]);
});

it("drops a coffee's truncated duration but keeps hot water's", () => {
  expect([duration(0x02, 2), duration(0x02, 15), duration(0x0d, 11), duration(0x02, null)]).toEqual([null, 15, 11, null]);
  expect([duration(0x03, 25, { partial: true }), duration(0x0d, 20, { partial: true })]).toEqual([null, null]);
  expect(duration(0x03, 35, { approx: true })).toBeNull();
});

it("scales the machine's target to the whole product", () => {
  expect([recipeMl(0x03, 100), recipeMl(0x13, 100), recipeMl(0x30, 45), recipeMl(0x0d, 240)]).toEqual([100, 200, 90, 240]);
});
