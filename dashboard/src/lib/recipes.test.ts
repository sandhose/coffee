import { describe, expect, it } from "vitest";
import { summarizeRecipes } from "./recipes";

const row = (code: number, volume_ml: number | null, strength: number | null, n: number) => ({ code, volume_ml, strength, n });

describe("summarizeRecipes", () => {
  it("counts two cups per double and none more for the doppio", () => {
    const { mix } = summarizeRecipes([row(0x12, 90, null, 3), row(0x12, null, null, 2), row(0x30, 90, 8, 1)]);
    expect(mix.map((m) => [m.name, m.n, m.cups])).toEqual([
      ["2 Espressi", 5, 10],
      ["Espresso doppio", 1, 1],
    ]);
  });

  it("bins volumes per cup, without hot water and pots", () => {
    const { volume } = summarizeRecipes([
      row(0x12, 90, null, 3),
      row(0x02, 45, 8, 1),
      row(0x02, 60, 8, 5),
      row(0x03, 500, 5, 1),
      row(0x0d, 220, null, 9),
      row(0x0c, 360, 5, 9),
    ]);
    expect(volume.cups).toBe(13);
    expect(volume.bins[2]).toMatchObject({ espressi2: 6, espresso: 1 });
    expect(volume.bins.at(-1)).toMatchObject({ coffee: 1, other: 0 });
    expect(volume.usual).toEqual({ espressi2: 45, espresso: 60 });
  });

  it("halves the doppio's strength and counts the doubles without one", () => {
    const { strength } = summarizeRecipes([row(0x30, 90, 20, 1), row(0x03, 100, 5, 2), row(0x13, 200, null, 4), row(0x0d, 200, null, 1)]);
    expect(strength.bins[9]!.other).toBe(1);
    expect(strength.bins[4]!.coffee).toBe(2);
    expect([strength.brews, strength.doublesWithout]).toEqual([3, 4]);
  });
});
