import { expect, it } from "vitest";
import { cupsOf, fullDuration, recipeMl, shotsOf } from "./products";

it("counts cups and shots per product", () => {
  expect([0x12, 0x30, 0x0d, 0x03].map(cupsOf)).toEqual([2, 1, 1, 1]);
  expect([0x12, 0x30, 0x0d, 0x03].map(shotsOf)).toEqual([2, 2, 0, 1]);
});

it("drops a coffee's truncated duration but keeps hot water's", () => {
  expect([fullDuration(0x02, 2), fullDuration(0x02, 15), fullDuration(0x0d, 11), fullDuration(0x02, null)]).toEqual([null, 15, 11, null]);
  expect([fullDuration(0x03, 25, true), fullDuration(0x0d, 20, true)]).toEqual([null, null]);
});

it("scales the machine's target to the whole product", () => {
  expect([recipeMl(0x03, 100), recipeMl(0x13, 100), recipeMl(0x30, 45), recipeMl(0x0d, 240)]).toEqual([100, 200, 90, 240]);
});
