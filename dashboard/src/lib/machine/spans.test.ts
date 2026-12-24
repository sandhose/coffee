import { describe, expect, it } from "vitest";
import type { Signal } from "./signals";
import { blockSpans, machineSpans, totalSeconds } from "./spans";

let seq = 0;
const status = (ts: number, name: string, run = 1): Signal => ({ ts, run, seq: seq++, status: name, bit: null, active: null });
const alert = (ts: number, bit: number, active: 0 | 1, run = 1): Signal => ({ ts, run, seq: seq++, status: null, bit, active });
const compact = (spans: { from: number; to: number; state: string }[]) => spans.map((s) => [s.from, s.to, s.state]);

const END = 100_000;

describe("machineSpans", () => {
  it("joins connected and machine_alert, and clips to the window and to now", () => {
    const signals = [status(0, "connected"), status(2000, "machine_alert"), status(3000, "connected"), status(5000, "cleaning")];
    expect(compact(machineSpans(signals, 1000, END, 6000))).toEqual([
      [1000, 5000, "on"],
      [5000, 6000, "care"],
    ]);
  });

  it("bridges a short unannounced absence but not an announced one", () => {
    const dropout = [status(0, "connected"), status(1000, "away"), status(1200, "connected")];
    expect(compact(machineSpans(dropout, 0, END, 5000))).toEqual([[0, 5000, "on"]]);
    const shutdown = [...dropout, alert(993, 17, 1)];
    expect(compact(machineSpans(shutdown, 0, END, 5000))).toEqual([
      [0, 1000, "on"],
      [1000, 1200, "off"],
      [1200, 5000, "on"],
    ]);
  });

  it("merges on/off flaps around a reconnect", () => {
    const signals = [status(0, "away"), status(1000, "connected"), status(1010, "away"), status(1500, "connected")];
    expect(compact(machineSpans(signals, 0, END, 3000))).toEqual([
      [0, 1500, "off"],
      [1500, 3000, "on"],
    ]);
  });

  it("leaves out time the monitor spent searching, and everything before the first signal", () => {
    expect(machineSpans([], 0, END, 5000)).toEqual([]);
    expect(compact(machineSpans([status(100, "scanning"), status(2000, "connected")], 0, END, 5000))).toEqual([[2000, 5000, "on"]]);
  });
});

describe("blockSpans", () => {
  const on = [{ from: 0, to: 5000, state: "on" as const }, { from: 5000, to: 9000, state: "off" as const }];

  it("counts the tray and grounds alerts of one intervention once", () => {
    const signals = [alert(100, 2, 1), alert(130, 0, 1), alert(130, 4, 1), alert(140, 2, 0), alert(160, 0, 0), alert(160, 4, 0)];
    expect(blockSpans(signals, on, 9000)).toEqual([{ from: 100, to: 160, reasons: ["grounds", "tray"], abandoned: false }]);
  });

  it("ends a stop when the machine goes off and marks it abandoned", () => {
    expect(blockSpans([alert(4000, 1, 1)], on, 9000)).toEqual([{ from: 4000, to: 5000, reasons: ["water"], abandoned: true }]);
  });

  it("forgets alerts of an earlier run that were not raised again", () => {
    const signals = [alert(100, 1, 1), status(400, "booting", 2)];
    expect(blockSpans(signals, on, 9000)).toEqual([{ from: 100, to: 400, reasons: ["water"], abandoned: false }]);
  });

  it("does not call a stop abandoned while the machine is still on", () => {
    const spans = blockSpans([alert(4000, 10, 1)], [{ from: 0, to: 4500, state: "on" }], 4500);
    expect(spans).toEqual([{ from: 4000, to: 4500, reasons: ["beans"], abandoned: false }]);
    expect(totalSeconds(spans)).toBe(500);
  });
});
