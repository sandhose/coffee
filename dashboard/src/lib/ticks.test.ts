import { expect, it } from "vitest";
import { niceTicks } from "./ticks";

it("covers the maximum with round steps", () => {
  expect(niceTicks(53)).toEqual([0, 20, 40, 60]);
  expect(niceTicks(1000)).toEqual([0, 250, 500, 750, 1000]);
  expect(niceTicks(3)).toEqual([0, 1, 2, 3]);
  expect(niceTicks(9)).toEqual([0, 5, 10]);
  expect(niceTicks(2.83, 4, false)).toEqual([0, 1, 2, 3]);
  expect(niceTicks(0)).toEqual([0, 1]);
});
