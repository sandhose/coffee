import { describe, expect, it } from "vitest";
import { bucketVolume } from "@/lib/volume";
import { volumeRecords } from "./volume-records";

const at = (iso: string, volume_ml: number | null, code = 0x03) => ({ ts: Date.parse(iso) / 1000, code, n: 1, volume_ml });

describe("volumeRecords", () => {
  const medians = new Map([[0x03, 100]]);
  const brews = [
    at("2026-11-13T09:00:00Z", 900), // incomplete
    at("2026-11-17T09:10:00Z", 120),
    at("2026-11-17T09:50:00Z", null),
    at("2026-11-17T11:00:00Z", 200, 0x13),
    at("2026-11-18T09:00:00Z", 300, 0x0d),
    at("2026-11-23T09:00:00Z", 800), // in the running week
    at("2026-11-24T09:00:00Z", 850), // today
  ];
  const days = bucketVolume(brews, medians, "2026-11-13", "2026-11-25", "day");
  const records = volumeRecords(brews, days, medians, "2026-11-24", new Set(["2026-11-13"]));

  it("ranks complete days, weeks and hours", () => {
    expect(records.days.slice(0, 2)).toEqual([
      { date: "2026-11-23", recorded: 800, estimated: 0, brews: 1 },
      { date: "2026-11-17", recorded: 320, estimated: 100, brews: 3 },
    ]);
    expect(records.weeks).toEqual([{ date: "2026-11-16", recorded: 620, estimated: 100, brews: 4 }]);
    expect(records.hours[2]).toEqual({ date: "2026-11-17", hour: 10, recorded: 120, estimated: 100, brews: 2 });
  });

  it("keeps doubles and hot water apart from coffees", () => {
    expect(records.coffee).toEqual({ date: "2026-11-13", code: 0x03, ml: 900 });
    expect(records.water).toEqual({ date: "2026-11-18", code: 0x0d, ml: 300 });
  });
});
