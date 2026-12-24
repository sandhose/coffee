import { describe, expect, it } from "vitest";
import { statusPoints } from "./away";
import { buildLog as build, foldDrawer, type Incident } from "./incidents";
import { explicitRuns } from "./firmware";
import type { Signal, SupplyKind } from "./signals";

const T0 = 1_796_630_400;

/** Rows as `[seconds after T0, bit, active]` or `[seconds after T0, status]`. */
function run(rows: ([number, number, 0 | 1] | [number, string])[], id = 1): Signal[] {
  return rows.map((r, seq) =>
    r.length === 3
      ? { run: id, seq, ts: T0 + r[0], bit: r[1], active: r[2], status: null }
      : { run: id, seq, ts: T0 + r[0], bit: null, active: null, status: r[1] },
  );
}

const byTime = (a: Signal, b: Signal) => a.ts - b.ts || a.seq - b.seq;
/** Brews in use at every hour keep `away` from being read as the auto-off. */
const inUse = [-60, 3000, 8950].map((s) => ({ ts: T0 + s }));
const buildLog = (rows: Signal[], brews: { ts: number; n: number }[]) => {
  const sorted = [...rows].sort(byTime);
  const explicit = explicitRuns([], rows);
  return build(sorted, statusPoints(sorted, inUse, [], explicit), brews, explicit);
};

const shape = (rows: Signal[], brews: { ts: number; n: number }[] = []) =>
  buildLog(rows, brews).incidents.map((i) => [i.kind, i.start - T0, i.end === null ? null : i.end - T0, i.endedBy]);

describe("buildLog", () => {
  it("counts the tray and the coffee bin as one incident", () => {
    expect(shape(run([[0, "connected"], [10, 0, 1], [10, 4, 1], [70, 0, 0], [70, 4, 0]]))).toEqual([["tray", 10, 70, "fixed"]]);
  });

  it("merges flaps of one kind and keeps distant ones apart", () => {
    expect(shape(run([[0, "connected"], [10, 1, 1], [20, 1, 0], [50, 1, 1], [90, 1, 0], [200, 1, 1], [210, 1, 0]]))).toEqual([
      ["water", 10, 90, "fixed"],
      ["water", 200, 210, "fixed"],
    ]);
  });

  it("ends an incident at the shutdown, not when the stale alert clears at the next start", () => {
    const rows = run([[0, "connected"], [100, 1, 1], [3600, 17, 1], [3607, "away"], [9000, "connected"], [9018, 1, 0], [9018, 17, 0]]);
    expect(shape(rows)).toEqual([["water", 100, 3607, "machine_off"]]);
    expect(buildLog(rows, []).on.map((s) => [s.start - T0, s.end && s.end - T0])).toEqual([[0, 3607], [9000, null]]);
  });

  it("does not take an alert that the shutdown itself cleared for a fix", () => {
    expect(shape(run([[0, "connected"], [100, 2, 1], [3599, 2, 0], [3600, 17, 1], [3607, "away"]]))).toEqual([
      ["grounds", 100, 3599, "machine_off"],
    ]);
  });

  it("takes a clear just before `machine_off` for a fix, as the board holds back those of the shutdown", () => {
    expect(shape(run([[0, "connected"], [100, 2, 1], [200, 1, 1], [3590, 2, 0], [3600, 17, 1], [3607, "machine_off"]]))).toEqual([
      ["grounds", 100, 3590, "fixed"],
      ["water", 200, 3607, "machine_off"],
    ]);
  });

  it("opens a new incident when the alert is still there at the next start", () => {
    expect(shape(run([[0, "connected"], [100, 1, 1], [3600, 17, 1], [3607, "away"], [9000, 17, 0], [9100, 1, 0]]))).toEqual([
      ["water", 100, 3607, "machine_off"],
      ["water", 9000, 9100, "fixed"],
    ]);
  });

  it("keeps an incident open across a short loss of radio contact", () => {
    expect(shape(run([[0, "connected"], [100, 1, 1], [200, "away"], [300, "machine_alert"], [400, 1, 0]]))).toEqual([
      ["water", 100, 400, "fixed"],
    ]);
  });

  it("does not take the please_wait before a full drawer for a shutdown", () => {
    expect(shape(run([[0, "connected"], [100, 17, 1], [105, 2, 1], [105, 17, 0], [130, 2, 0]]))).toEqual([["grounds", 105, 130, "fixed"]]);
  });

  it("ends incidents when a care programme starts", () => {
    const rows = run([[0, "connected"], [100, 1, 1], [400, "care"], [900, "descaling"], [2000, 1, 0], [2600, "connected"]]);
    expect(shape(rows)).toEqual([["water", 100, 400, "fixed"]]);
    expect(buildLog(rows, []).care).toEqual([{ start: T0 + 400, end: T0 + 2600 }]);
  });

  it("trusts only the newest run for what is active now", () => {
    const old = run([[0, "connected"], [100, 1, 1]], 1);
    const recent = run([[900, "booting"], [910, "connected"], [1000, 10, 1]], 2);
    const log = buildLog([...recent, ...old], []);
    expect(log.incidents.map((i) => [i.kind, i.endedBy])).toEqual([["water", "lost"], ["beans", "ongoing"]]);
    expect(log.state).toBe("on");
  });

  it("ends an incident when a restarted board says that the alert is clear", () => {
    const old = run([[0, "connected"], [100, 1, 1], [200, 2, 1]], 1);
    const recent = run([[900, "booting"], [910, "connected"], [920, 2, 1], [920, 0, 0], [920, 1, 0], [990, 2, 0]], 2);
    expect(shape([...old, ...recent])).toEqual([
      ["water", 100, 920, "fixed"],
      ["grounds", 200, 200, "lost"],
      ["grounds", 920, 990, "fixed"],
    ]);
  });

  it("counts brews since the previous incident of the same kind", () => {
    const brews = [{ ts: T0 + 50, n: 1 }, { ts: T0 + 300, n: 1 }, { ts: T0 + 400, n: 2 }, { ts: T0 + 600, n: 1 }];
    const log = buildLog(run([[0, "connected"], [100, 1, 1], [150, 1, 0], [500, 1, 1], [550, 1, 0]]), brews);
    expect(log.incidents.map((i) => i.brewsSincePrevious)).toEqual([null, 3]);
  });
});

function incident(kind: SupplyKind, start: number, end: number | null, endedBy: Incident["endedBy"] = end === null ? "ongoing" : "fixed"): Incident {
  return { kind, start: T0 + start, end: end === null ? null : T0 + end, endedBy, brewsSincePrevious: null };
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
