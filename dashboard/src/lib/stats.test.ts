import { expect, it } from "vitest";
import { median, quantile } from "./stats";

it("interpolates quantiles", () => {
  expect(quantile([4, 1, 3, 2], 0.5)).toBe(2.5);
  expect(quantile([1, 2, 3, 4, 5], 0.25)).toBe(2);
  expect(quantile([7], 0.9)).toBe(7);
  expect(quantile([], 0.5)).toBeNull();
});

it("takes the median of odd, even and empty lists", () => {
  expect([median([9, 1, 5]), median([1, 2, 10, 4]), median([])]).toEqual([5, 3, null]);
});
