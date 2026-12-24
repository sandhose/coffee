import { describe, expect, it } from "vitest";
import { classifyAway, statusPoints as build } from "./away";
import { explicitRuns } from "./firmware";
import type { Outage } from "../types/contact";
import type { Signal } from "./signals";

const T = 1_798_000_000;
const away = [{ ts: T, status: "away" as const, run: 1 }];
const statusOf = (waits: number[], uses: number[], explicit: number[] = []) => classifyAway(away, waits, uses, new Set(explicit))[0]!.status;

describe("classifyAway", () => {
  it("reads a please_wait rise just before as a shutdown", () => {
    expect(statusOf([T - 7], [T - 1477])).toBe("off");
  });

  it("reads an hour without use as the auto-off, even when the alert was missed", () => {
    expect(statusOf([], [T - 3590])).toBe("off");
    expect(statusOf([T - 12_445], [T - 13_430])).toBe("off");
    expect(statusOf([], [])).toBe("off");
  });

  it("keeps a dropout during use as away", () => {
    expect(statusOf([T - 466], [T - 364])).toBe("away");
    expect(statusOf([], [T - 47])).toBe("away");
  });

  it("ignores what happened after the machine was lost", () => {
    expect(statusOf([T + 5], [T - 300, T + 60])).toBe("away");
  });

  it("leaves the other statuses alone", () => {
    const point = { ts: T, status: "connected" as const };
    expect(classifyAway([{ ...point, run: 1 }], [T - 5], [], new Set())).toEqual([point]);
  });

  it("takes the word of a run that would have said machine_off", () => {
    expect(statusOf([T - 7], [], [1])).toBe("away");
    expect(statusOf([T - 7], [], [2])).toBe("off");
  });
});

const status = (ts: number, name: string, run = 1): Signal => ({ ts, run, seq: ts, status: name, bit: null, active: null });
const alert = (ts: number, bit: number, run = 1): Signal => ({ ts, run, seq: ts, status: null, bit, active: 1 });
/** `runs` are those that sent a heartbeat. */
const statusPoints = (signals: Signal[], events: { ts: number }[], outages: Outage[] = [], runs: number[] = []) =>
  build(signals, events, outages, explicitRuns(runs, signals));

describe("statusPoints", () => {
  it("skips the monitor's own statuses", () => {
    const signals = [status(0, "connected"), status(5000, "scanning"), status(6000, "away"), status(7000, "connected"), status(9000, "away")];
    expect(statusPoints(signals, [{ ts: 100 }, { ts: 8900 }]).map((p) => [p.ts, p.status])).toEqual([
      [0, "connected"],
      [6000, "off"],
      [7000, "connected"],
      [9000, "away"],
    ]);
  });

  it("takes the first alert after a restart or an absence as contact with the machine", () => {
    const signals = [status(0, "booting"), alert(77, 33), alert(82, 2), status(188, "machine_alert"), status(9000, "away"), alert(9900, 1)];
    expect(statusPoints(signals, [])).toEqual([
      { ts: 0, status: "booting" },
      { ts: 77, status: "connected" },
      { ts: 188, status: "machine_alert" },
      { ts: 9000, status: "off" },
      { ts: 9900, status: "connected" },
    ]);
  });

  // Brews at every turn, so that no `away` is read as the auto-off.
  const inUse = [0, 1000, 2000, 3000, 4000].map((ts) => ({ ts }));
  const pointsOf = (signals: Parameters<typeof statusPoints>[0]) => statusPoints(signals, inUse).map((p) => [p.ts, p.status]);

  it("takes the board's word that the machine is off, until its next alert", () => {
    expect(pointsOf([status(0, "connected"), status(1000, "machine_off"), alert(2000, 1)])).toEqual([
      [0, "connected"],
      [1000, "off"],
      [2000, "connected"],
    ]);
  });

  it("keeps the machine off across restarts of the board", () => {
    const off = [status(0, "connected"), status(1000, "machine_off"), status(1500, "booting"), status(1501, "away"), status(1600, "booting"), status(1602, "away")];
    expect(pointsOf([...off, status(2000, "connected")])).toEqual([
      [0, "connected"],
      [1000, "off"],
      [2000, "connected"],
    ]);
  });

  it("shows an outage while the machine is off, and off again after it", () => {
    const signals = [status(1000, "machine_off"), status(9000, "booting"), status(9002, "away"), status(9500, "connected")];
    expect(statusPoints(signals, inUse, [{ from: 5000, to: 8995 }]).map((p) => [p.ts, p.status])).toEqual([
      [1000, "off"],
      [5000, "offline"],
      [9000, "off"],
      [9500, "connected"],
    ]);
  });

  it("lets go of off once a restarted board has heard the machine", () => {
    const signals = [status(1000, "machine_off"), status(1500, "booting"), status(1510, "connected"), status(2000, "away")];
    expect(pointsOf(signals).slice(1)).toEqual([[1510, "connected"], [2000, "away"]]);
    expect(pointsOf([status(1000, "machine_off"), status(1500, "booting"), alert(1520, 1), status(2000, "away")]).slice(1)).toEqual([
      [1520, "connected"],
      [2000, "away"],
    ]);
  });

  it("keeps an away without a restart apart from the off before it", () => {
    expect(pointsOf([status(1000, "machine_off"), status(2000, "away")])).toEqual([[1000, "off"], [2000, "away"]]);
  });

  it("guesses for runs of older firmware only, on either side of an update", () => {
    const old = [status(0, "connected"), alert(8993, 17), status(9000, "away"), status(20_000, "connected"), status(30_000, "away"), status(31_000, "connected")];
    const recent = [status(40_000, "booting", 2), status(40_050, "connected", 2), status(50_000, "away", 2), status(51_000, "connected", 2), alert(60_000, 17, 2), status(60_005, "away", 2)];
    expect(statusPoints([...old, ...recent], [], [], [2]).map((p) => [p.ts, p.status])).toEqual([
      [0, "connected"],
      [9000, "off"],
      [20_000, "connected"],
      [30_000, "off"],
      [31_000, "connected"],
      [40_000, "booting"],
      [40_050, "connected"],
      [50_000, "away"],
      [51_000, "connected"],
      [60_005, "away"],
    ]);
  });

  it("keeps a machine that an older run lost off when the board restarts with newer firmware", () => {
    const signals = [status(0, "connected"), alert(8993, 17), status(9000, "away"), status(12_000, "booting", 2), status(12_002, "away", 2)];
    expect(statusPoints(signals, [], [], [2]).at(-1)).toEqual({ ts: 9000, status: "off" });
  });
});
