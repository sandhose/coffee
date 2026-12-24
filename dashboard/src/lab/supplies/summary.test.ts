import { describe, expect, it } from "vitest";
import { midnightUtc } from "@/lib/time";
import type { Incident, MachineLog, SupplyKind } from "./incidents";
import { covered, dayUse, foldDrawer, groundsForecast, quantile, summarise } from "./summary";

const T0 = midnightUtc("2026-12-08") + 36_000;

function incident(kind: SupplyKind, start: number, end: number | null, endedBy: Incident["endedBy"] = end === null ? "ongoing" : "fixed"): Incident {
  return { kind, start: T0 + start, end: end === null ? null : T0 + end, endedBy, brewsSincePrevious: null };
}

const brewsAt = (from: number, count: number) => Array.from({ length: count }, (_, i) => ({ at: T0 + from + i, n: 1 }));

function log(incidents: Incident[], extra: Partial<MachineLog> = {}): MachineLog {
  return { incidents, on: [{ start: T0, end: null }], care: [], state: "on", ...extra };
}

describe("foldDrawer", () => {
  it("extends the grounds incident until the drawer is back", () => {
    const folded = foldDrawer([incident("grounds", 0, 14), incident("tray", 6, 52)], []);
    expect(folded).toMatchObject([{ kind: "grounds", end: T0 + 52 }]);
  });

  it("keeps a drawer pulled at another time", () => {
    expect(foldDrawer([incident("grounds", 0, 14), incident("tray", 600, 700)], [])).toHaveLength(2);
  });

  it("marks an alert raised again after a shutdown", () => {
    const folded = foldDrawer([incident("water", 0, 3600, "machine_off"), incident("water", 9000, 9100)], []);
    expect(folded.map((i) => i.continues)).toEqual([false, true]);
  });
});

describe("summarise", () => {
  it("restarts the grounds count when the drawer is pulled between two alerts", () => {
    const brews = [...brewsAt(100, 15), ...brewsAt(1100, 23)];
    const s = summarise(log([incident("grounds", 0, 50), incident("tray", 1000, 1060), incident("grounds", 2000, 2050)]), brews)!;
    expect(s.intervals.grounds).toEqual([{ at: T0 + 2000, brews: 23 }]);
    expect(s.since.grounds).toEqual({ at: T0 + 2000, brews: 0 });
  });

  it("does not restart the count for a drawer nudged for a second", () => {
    const brews = brewsAt(100, 7);
    const s = summarise(log([incident("grounds", 0, 50), incident("tray", 1000, 1001)]), brews)!;
    expect(s.since.grounds?.brews).toBe(7);
  });

  it("returns null before the machine was ever seen on", () => {
    expect(summarise(log([], { on: [], state: "unknown" }), [])).toBeNull();
  });
});

describe("dayUse", () => {
  it("counts overlapping incidents once and splits at midnight", () => {
    const evening = midnightUtc("2026-12-09") - 600 - T0;
    const incidents = [incident("grounds", 0, 100), incident("water", 50, 150), incident("beans", evening, null)];
    const now = midnightUtc("2026-12-09") + 300;
    const days = dayUse(log(incidents), incidents, now);
    expect(days.map((d) => d.blocked)).toEqual([
      { grounds: 100, water: 50, tray: 0, beans: 600 },
      { grounds: 0, water: 0, tray: 0, beans: 300 },
    ]);
    expect(days.map((d) => d.on)).toEqual([14 * 3600, 300]);
  });
});

it("covered merges overlaps and clips to the window", () => {
  expect(covered([{ start: 0, end: 10 }, { start: 5, end: 20 }, { start: 30, end: 90 }], 2, 40)).toBe(28);
});

it("quantile interpolates", () => {
  expect(quantile([4, 1, 3, 2], 0.5)).toBe(2.5);
  expect(quantile([], 0.5)).toBeNull();
});

describe("groundsForecast", () => {
  const fills = Array.from({ length: 7 }, (_, i) => incident("grounds", i * 1000, i * 1000 + 50));
  const brews = [...Array.from({ length: 6 }, (_, i) => brewsAt(i * 1000 + 100, 23)).flat(), ...brewsAt(6100, 9)];

  it("counts down from the median", () => {
    expect(groundsForecast(summarise(log(fills), brews)!)).toMatchObject({ usual: 23, made: 9, left: 14, full: false });
  });

  it("is full while the alert is up, and says nothing before there is enough history", () => {
    const open = [...fills.slice(0, 6), incident("grounds", 6000, null)];
    expect(groundsForecast(summarise(log(open), brews)!)).toMatchObject({ left: 0, full: true });
    expect(groundsForecast(summarise(log(fills.slice(0, 3)), brews)!)).toBeNull();
  });
});
