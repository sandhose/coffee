import { describe, expect, it } from "vitest";
import { STEP_WIDTHS, hourSlice, stack, stackSteps } from "./layout";

describe("stack", () => {
  it("raises only marks that would touch, reusing the lowest free level", () => {
    expect(stack([], 6)).toEqual([]);
    expect(stack([0, 2, 4, 6, 20], 6)).toEqual([0, 1, 2, 0, 0]);
    expect(stack([5, 5, 5], 6)).toEqual([0, 1, 2]);
  });
});

describe("stackSteps", () => {
  it("needs fewer levels on a wider plot, and never lets dots of a level overlap", () => {
    const span = 13 * 3600;
    const seconds = Array.from({ length: 40 }, (_, i) => 7200 + i * 97);
    const steps = stackSteps(seconds, span, STEP_WIDTHS.map(() => 8));
    expect(steps[0]!.rows).toBeGreaterThan(steps.at(-1)!.rows);
    steps.forEach(({ levels, dot }, i) => {
      for (let level = 0; level <= Math.max(...levels); level++) {
        const xs = seconds.filter((_, k) => levels[k] === level).map((s) => (s / span) * STEP_WIDTHS[i]!);
        for (let k = 1; k < xs.length; k++) expect(xs[k]! - xs[k - 1]!).toBeGreaterThanOrEqual(dot - 1e-9);
      }
    });
  });

  it("has no rows without marks", () => {
    expect(stackSteps([], 3600, STEP_WIDTHS.map(() => 8)).map((s) => s.rows)).toEqual(STEP_WIDTHS.map(() => 0));
  });
});

describe("hourSlice", () => {
  it("cuts a brew that began in the previous hour", () => {
    expect(hourSlice(9 * 3600 + 60, 45)).toEqual({ hour: 9, from: 15, to: 60 });
    expect(hourSlice(9 * 3600 + 20, 45)).toEqual({ hour: 9, from: 0, to: 20 });
    expect(hourSlice(9 * 3600 + 20, null)).toEqual({ hour: 9, from: 20, to: 20 });
  });
});
