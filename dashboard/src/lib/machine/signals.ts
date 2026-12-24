// The board's log of alert and status transitions, and what its names stand for.

import { ALERT_BIT } from "../products";

/** A dated row of `signals`: `status` is set on status changes, `bit` and `active` on alerts. */
export interface Signal {
  ts: number;
  run: number;
  seq: number;
  status: string | null;
  bit: number | null;
  active: number | null;
}

/** A signal with its arrival time, which orders the runs whatever the board's clock said. */
export interface StoredSignal extends Signal {
  receivedMs: number;
}

/** The board's current run; only it says anything about the present. */
export function newestRun(signals: StoredSignal[]): number | null {
  return signals.reduce<StoredSignal | null>((m, s) => (m === null || s.receivedMs > m.receivedMs ? s : m), null)?.run ?? null;
}

/**
 * Alert bits that are up. An alert that clears while the board is down never
 * gets its falling edge, so those of older runs are not counted.
 */
export function activeAlerts(signals: StoredSignal[]): number[] {
  const run = newestRun(signals);
  const latest = new Map<number, StoredSignal>();
  for (const s of signals) {
    if (s.run !== run || s.bit === null) continue;
    const before = latest.get(s.bit);
    if (!before || s.seq > before.seq) latest.set(s.bit, s);
  }
  return [...latest.values()].filter((s) => s.active === 1).map((s) => s.bit!).sort((a, b) => a - b);
}

export type SupplyKind = "water" | "grounds" | "tray" | "beans";

/** Alerts that stop the machine until someone acts. The tray and the grounds drawer come out together. */
export const SUPPLY_OF_BIT: ReadonlyMap<number, SupplyKind> = new Map([
  [ALERT_BIT.fillWater, "water"],
  [ALERT_BIT.emptyGrounds, "grounds"],
  [ALERT_BIT.insertTray, "tray"],
  [ALERT_BIT.insertCoffeeBin, "tray"],
  [ALERT_BIT.noBeans, "beans"],
]);

/** Statuses during a care programme. */
export const CARE_STATUSES: ReadonlySet<string> = new Set(["care", "descaling", "cleaning"]);
/** Statuses that show the machine switched on. */
export const ON_STATUSES: ReadonlySet<string> = new Set(["connected", "machine_alert", ...CARE_STATUSES]);

/** Off/on flaps around reconnects are shorter than this. */
export const FLAP_S = 45;
