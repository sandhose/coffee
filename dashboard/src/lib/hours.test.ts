import { expect, it } from "vitest";
import { hourWindow } from "./hours";

it("widens the window to whole hours that hold every time", () => {
  expect(hourWindow([])).toEqual([8, 20]);
  expect(hourWindow([9.5, 19.9])).toEqual([8, 20]);
  expect(hourWindow([5.8, 20])).toEqual([5, 21]);
  expect(hourWindow([18.5], [8, 19])).toEqual([8, 19]);
});
