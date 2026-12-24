// The board reports `away` whether the machine switched itself off or its
// radio dropped out. This tells the two apart from what happened just before.

import type { StatusPoint } from "../aggregate";
import { ALERT_BIT, MACHINE_STATUSES } from "../products";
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

/**
 * Turns `away` into `off` when the machine was shutting down or had been idle
 * for as long as its auto-off delay. `waits` are the times of please_wait
 * rises and `uses` those of brews and care programmes, both ascending and
 * reaching back at least an hour before the first point.
 */
export function classifyAway(points: StatusPoint[], waits: number[], uses: number[]): StatusPoint[] {
  return points.map((p) => {
    if (p.status !== "away") return p;
    const shutdown = anyWithin(waits, p.ts - SHUTDOWN_S, p.ts);
    const idle = !anyWithin(uses, p.ts - IDLE_S, p.ts);
    return shutdown || idle ? { ts: p.ts, status: "off" } : p;
  });
}

const isMachineStatus = (s: Signal): s is Signal & StatusPoint => (MACHINE_STATUSES as readonly (string | null)[]).includes(s.status);

/**
 * The board can pass on alerts minutes before it reports a status. Only a
 * machine within reach has alerts, so the first one ends `booting` and `away`.
 */
function heardAlerts(signals: Signal[]): StatusPoint[] {
  const out: StatusPoint[] = [];
  for (const s of signals) {
    if (isMachineStatus(s)) out.push({ ts: s.ts, status: s.status });
    else if (s.bit !== null && ["booting", "away"].includes(out.at(-1)?.status ?? "")) out.push({ ts: s.ts, status: "connected" });
  }
  return out;
}

/**
 * Every change of the machine's status, with `away` and `off` told apart.
 * `signals` and `events` are all there are, in time order.
 */
export function statusPoints(signals: Signal[], events: { ts: number }[]): StatusPoint[] {
  return classifyAway(
    heardAlerts(signals),
    signals.filter((s) => s.bit === ALERT_BIT.pleaseWait && s.active === 1).map((s) => s.ts),
    events.map((e) => e.ts),
  );
}
