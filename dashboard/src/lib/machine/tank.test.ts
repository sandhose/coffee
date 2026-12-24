import { describe, expect, it } from "vitest";
import type { Incident } from "@/lib/machine/incidents";
import { tankUse } from "./tank";

const water = (start: number, end: number | null, endedBy: Incident["endedBy"] = "fixed"): Incident => ({ kind: "water", start, end, endedBy, brewsSincePrevious: null });
const coffee = (ts: number, volume_ml: number | null = 100) => ({ ts, code: 0x03, n: 1, volume_ml });

describe("tankUse", () => {
  it("adds up the brews between water alerts", () => {
    const incidents = [water(1000, 1100), { ...water(1500, 1600), kind: "beans" as const }, water(5000, 5100), water(9000, 9100)];
    const brews = [coffee(900), coffee(2000), coffee(3000, null), coffee(6000), coffee(9500, 140)];
    const { refills, median } = tankUse(incidents, [9800], brews, new Map([[0x03, 120]]));
    expect(refills).toEqual([
      { from: 1000, to: 5000, recorded: 100, estimated: 120, brews: 2, care: false },
      { from: 5000, to: 9000, recorded: 100, estimated: 0, brews: 1, care: true },
      { from: 9000, to: null, recorded: 140, estimated: 0, brews: 1, care: true },
    ]);
    expect(median).toBe(220);
  });

  it("does not count an alert raised again after the machine went off", () => {
    const { refills } = tankUse([water(1000, 1100, "machine_off"), water(5000, 5100)], [], [coffee(6000)], new Map());
    expect(refills.map((r) => r.from)).toEqual([1000]);
  });
});
