import { describe, expect, it } from "vitest";
import type { StatusPoint } from "../aggregate";
import type { MachineStatus } from "../products";
import type { Incident } from "./incidents";
import type { SupplyKind } from "./signals";
import { clip, machineSpans, stopsOf, totalSeconds } from "./spans";

const points = (...rows: [number, MachineStatus][]): StatusPoint[] => rows.map(([ts, status]) => ({ ts, status }));
const incident = (kind: SupplyKind, start: number, end: number | null, endedBy: Incident["endedBy"] = "fixed"): Incident => ({
  kind,
  start,
  end,
  endedBy,
  brewsSincePrevious: null,
});

describe("machineSpans", () => {
  it("joins connected and machine_alert, and clips to the window and to now", () => {
    const p = points([0, "connected"], [2000, "machine_alert"], [3000, "connected"], [5000, "cleaning"]);
    expect(machineSpans(p, 1000, 100_000, 6000)).toEqual([
      { from: 1000, to: 5000, state: "on" },
      { from: 5000, to: 6000, state: "care" },
    ]);
  });

  it("tells off from out of reach", () => {
    const p = points([0, "booting"], [10, "away"], [100, "connected"], [500, "off"]);
    expect(machineSpans(p, 0, 100_000, 900).map((s) => [s.from, s.state])).toEqual([
      [0, "away"],
      [100, "on"],
      [500, "off"],
    ]);
  });
});

describe("stopsOf", () => {
  it("makes one stop of incidents that overlap", () => {
    const stops = stopsOf([incident("grounds", 100, 140), incident("tray", 130, 160), incident("water", 400, 500)], 9000);
    expect(stops).toEqual([
      { from: 100, to: 160, reasons: ["grounds", "tray"], abandoned: false },
      { from: 400, to: 500, reasons: ["water"], abandoned: false },
    ]);
    expect(totalSeconds(stops)).toBe(160);
  });

  it("marks a stop left until the machine went off, and runs an ongoing one until now", () => {
    expect(stopsOf([incident("water", 100, 200, "machine_off"), incident("beans", 300, null, "ongoing")], 350)).toEqual([
      { from: 100, to: 200, reasons: ["water"], abandoned: true },
      { from: 300, to: 350, reasons: ["beans"], abandoned: false },
    ]);
  });
});

it("clips to a window", () => {
  expect(clip([{ from: 0, to: 10 }, { from: 5, to: 30 }, { from: 40, to: 50 }], 10, 45)).toEqual([
    { from: 10, to: 30 },
    { from: 40, to: 45 },
  ]);
});
