import { describe, expect, it } from "vitest";
import { medianVolumes } from "@/lib/volume";
import { MIN_MONTH_CUPS, cupSizesOf, productVolumes } from "./product-volumes";

const at = (iso: string, code: number, volume_ml: number | null) => ({ ts: Date.parse(iso) / 1000, code, n: 1, volume_ml });

describe("productVolumes", () => {
  it("orders by total and halves a double per cup", () => {
    const rows = [at("2026-12-01T09:00:00Z", 0x02, 45), at("2026-12-01T09:00:00Z", 0x13, 200), at("2026-12-01T09:00:00Z", 0x13, null), at("2026-12-01T09:00:00Z", 0x3f, null)];
    const [first, second, third] = productVolumes(rows, medianVolumes(rows));
    expect(first).toMatchObject({ code: 0x13, brews: 2, cups: 4, recorded: 200, estimated: 200, knownCups: 2, perCup: [100, 100, 100] });
    expect(second).toMatchObject({ code: 0x02, recorded: 45, estimated: 0 });
    expect(third).toMatchObject({ code: 0x3f, estimated: 0, perCup: null });
  });
});

describe("cupSizesOf", () => {
  it("finds the most common size and leaves thin months out", () => {
    const december = Array.from({ length: MIN_MONTH_CUPS }, (_, i) => at("2026-12-01T09:00:00Z", 0x03, i < 15 ? 100 : 160));
    const [coffee, ...rest] = cupSizesOf([at("2026-11-01T09:00:00Z", 0x03, 140), at("2026-11-01T09:00:00Z", 0x02, null), ...december], [0x02, 0x03]);
    expect(rest).toEqual([]);
    expect(coffee).toMatchObject({ code: 0x03, common: 100, median: 100, cups: 21, sizes: [[100, 15], [140, 1], [160, 5]] });
    expect(coffee!.months).toEqual([{ month: "2026-12-01", cups: 20, mean: 115, perCup: [100, 100, 115], common: 0.75 }]);
  });
});
