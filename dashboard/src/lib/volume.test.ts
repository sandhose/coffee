import { describe, expect, it } from "vitest";
import { bucketBrews } from "./aggregate";
import { asMeasure, bucketVolume, formatAmount, formatLitres, formatMeasure, formatTick, medianVolumes, mlOf, plausibleVolume, pouredBy, volumeOf } from "./volume";

const COFFEE = 0x03;
const TWO_COFFEES = 0x13;
const HOT_WATER = 0x0d;
const row = (code: number, volume_ml: number | null, n = 1) => ({ code, n, volume_ml });
const at = (iso: string, code: number, volume_ml: number | null) => ({ ts: Date.parse(iso) / 1000, ...row(code, volume_ml) });

const medians = medianVolumes([row(COFFEE, 100), row(COFFEE, 100), row(COFFEE, 160), row(TWO_COFFEES, 120), row(TWO_COFFEES, 200), row(COFFEE, null), row(0x80, 900)]);

describe("medianVolumes", () => {
  it("takes the median of what was recorded, care programmes left out", () => {
    expect([...medians]).toEqual([
      [COFFEE, 100],
      [TWO_COFFEES, 160],
    ]);
  });
});

describe("plausibleVolume", () => {
  it("keeps a volume up to the product's limit and drops one above it", () => {
    expect(plausibleVolume(COFFEE, 240)).toBe(240);
    expect(plausibleVolume(COFFEE, 245)).toBeNull();
    expect(plausibleVolume(TWO_COFFEES, 480)).toBe(480);
    expect(plausibleVolume(TWO_COFFEES, 485)).toBeNull();
    expect(plausibleVolume(HOT_WATER, 250)).toBe(250);
    expect(plausibleVolume(HOT_WATER, 610)).toBeNull();
  });

  it("leaves unknown volumes and products without a limit alone", () => {
    expect(plausibleVolume(COFFEE, null)).toBeNull();
    expect(plausibleVolume(0x0c, 900)).toBe(900);
  });
});

describe("volumeOf", () => {
  it("keeps a recorded volume and fills an unknown one", () => {
    expect(volumeOf(row(COFFEE, 140), medians)).toEqual({ ml: 140, estimated: false });
    expect(volumeOf(row(COFFEE, null, 2), medians)).toEqual({ ml: 200, estimated: true });
    expect(volumeOf(row(HOT_WATER, null), medians)).toEqual({ ml: 0, estimated: true });
  });

  it("adds up by origin", () => {
    const sum = pouredBy([row(COFFEE, 140), row(COFFEE, null), row(TWO_COFFEES, 200)], medians);
    expect(sum).toEqual({ recorded: 340, estimated: 100 });
    expect(mlOf(sum)).toBe(440);
  });
});

const rows = [
  at("2026-11-30T22:30:00Z", COFFEE, 100), // 23:30 in Paris, a Monday
  at("2026-11-30T23:30:00Z", COFFEE, null), // 1 December in Paris
  at("2026-12-01T09:00:00Z", HOT_WATER, 250),
  at("2026-12-07T09:00:00Z", TWO_COFFEES, 200),
];

describe("bucketVolume", () => {
  it("splits days at Paris midnight and keeps empty ones", () => {
    const days = bucketVolume(rows, medians, "2026-11-30", "2026-12-03", "day");
    expect(days.map((d) => [d.date, d.recorded, d.estimated])).toEqual([
      ["2026-11-30", 100, 0],
      ["2026-12-01", 250, 100],
      ["2026-12-02", 0, 0],
    ]);
    expect(days[1]).toMatchObject({ hotWater: { recorded: 250, estimated: 0 }, brews: 2, cups: 2 });
    expect(days[1]!.series).toMatchObject({ coffee: { recorded: 0, estimated: 100 }, other: { recorded: 250, estimated: 0 } });
  });

  it("starts weeks on Monday and months on the 1st", () => {
    expect(bucketVolume(rows, medians, "2026-12-01", "2026-12-08", "week").map((b) => [b.date, mlOf(b), b.cups])).toEqual([
      ["2026-11-30", 450, 3],
      ["2026-12-07", 200, 2],
    ]);
    expect(bucketVolume(rows, medians, "2026-11-30", "2026-12-08", "month").map((b) => [b.date, mlOf(b)])).toEqual([
      ["2026-11-01", 100],
      ["2026-12-01", 550],
    ]);
  });
});

describe("asMeasure", () => {
  it("makes the brew aggregations add up cups or millilitres", () => {
    const totals = (measure: "brews" | "cups" | "ml") => bucketBrews(asMeasure(rows, measure, medians), "2026-11-30", "2026-12-08", "week").map((b) => b.total);
    expect(totals("brews")).toEqual([3, 1]);
    expect(totals("cups")).toEqual([3, 2]);
    expect(totals("ml")).toEqual([450, 200]);
  });
});

describe("formatting", () => {
  it("names the unit", () => {
    expect(formatLitres(586_905, 0)).toBe("587 L");
    expect(formatMeasure(1, "cups")).toBe("1 cup");
    expect(formatMeasure(47, "brews")).toBe("47 brews");
    expect(formatMeasure(5634, "ml")).toBe("5.63 L");
  });

  it("keeps three digits of litres", () => {
    expect([942, 9420, 9996, 41_500, 99_960, 586_905].map((ml) => formatAmount(ml, "ml"))).toEqual(["0.94 L", "9.42 L", "10.0 L", "41.5 L", "100 L", "587 L"]);
    expect(formatAmount(47.25, "brews")).toBe("47.3");
  });

  it("writes round axis values without padding", () => {
    expect([0, 2500, 10_000, 250].map((ml) => formatTick(ml, "ml"))).toEqual(["0 L", "2.5 L", "10 L", "0.25 L"]);
  });
});
