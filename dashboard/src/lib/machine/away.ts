// The board reports `away` when it lost the machine without hearing it switch
// off. Firmware that never says `machine_off` reports a switch-off that way
// too: for its runs, what happened just before tells the two apart.

import type { StatusPoint } from "../aggregate";
import { ALERT_BIT, MACHINE_STATUSES, type MachineStatus } from "../products";
import type { Outage } from "../types/contact";
import { markOutages } from "./contact";
import type { ExplicitRuns } from "./firmware";
import type { Signal } from "./signals";

/** Longest delay between a please_wait alert and the board losing the machine. */
const SHUTDOWN_S = 15;
/** The machine switches off after an hour idle; stamps may be a few minutes early or late. */
const IDLE_S = 55 * 60;

function anyWithin(sorted: number[], from: number, to: number): boolean {
  let lo = 0;
  let hi = sorted.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (sorted[mid]! < from) lo = mid + 1;
    else hi = mid;
  }
  return lo < sorted.length && sorted[lo]! <= to;
}

interface RunPoint extends StatusPoint {
  /** The board's run that reported it. */
  run: number;
}

/**
 * Turns the `away` of runs that are not `explicit` into `off` when the machine was shutting down or had been idle
 * for as long as its auto-off delay. `waits` are the times of please_wait
 * rises and `uses` those of brews and care programmes, both ascending and
 * reaching back at least an hour before the first point.
 */
export function classifyAway(points: RunPoint[], waits: number[], uses: number[], explicit: ExplicitRuns): StatusPoint[] {
  return points.map(({ run, ...p }) => {
    if (p.status !== "away" || explicit.has(run)) return p;
    const shutdown = anyWithin(waits, p.ts - SHUTDOWN_S, p.ts);
    const idle = !anyWithin(uses, p.ts - IDLE_S, p.ts);
    return shutdown || idle ? { ts: p.ts, status: "off" } : p;
  });
}

function machineStatusOf({ status }: Signal): MachineStatus | null {
  const known = MACHINE_STATUSES.find((name) => name === status) ?? null;
  return known === "machine_off" ? "off" : known;
}

/**
 * The board can pass on alerts minutes before it reports a status. Only a
 * machine within reach has alerts, so the first one ends `booting`, `away` and `off`.
 */
function heardAlerts(signals: Signal[]): RunPoint[] {
  const out: RunPoint[] = [];
  for (const s of signals) {
    const status = machineStatusOf(s);
    if (status) out.push({ ts: s.ts, status, run: s.run });
    else if (s.bit !== null && ["booting", "away", "off"].includes(out.at(-1)?.status ?? "")) out.push({ ts: s.ts, status: "connected", run: s.run });
  }
  return out;
}

/**
 * Keeps the machine `off` through the `booting` of a board that restarts
 * meanwhile, and the `away` after it: the board cannot tell that the machine is
 * still off. An outage in between stays `offline`.
 */
function offAcrossRestarts(points: StatusPoint[]): StatusPoint[] {
  const out: StatusPoint[] = [];
  let off = false;
  let restarted = false;
  for (const p of points) {
    if (off && (p.status === "booting" || p.status === "off" || (p.status === "away" && restarted))) {
      restarted ||= p.status === "booting";
      if (out.at(-1)?.status !== "off") out.push({ ts: p.ts, status: "off" });
      continue;
    }
    if (p.status !== "offline") {
      off = p.status === "off";
      restarted = false;
    }
    out.push(p);
  }
  return out;
}

/**
 * Every change of the machine's status, with `away` and `off` told apart and
 * the monitor's `outages` marked. `explicit` comes from `explicitRuns`.
 * `signals` and `events` are all there are, in time order.
 */
export function statusPoints(signals: Signal[], events: { ts: number }[], outages: Outage[], explicit: ExplicitRuns): StatusPoint[] {
  const waits = signals.filter((s) => s.bit === ALERT_BIT.pleaseWait && s.active === 1).map((s) => s.ts);
  const uses = events.map((e) => e.ts);
  return offAcrossRestarts(markOutages(classifyAway(heardAlerts(signals), waits, uses, explicit), outages));
}
