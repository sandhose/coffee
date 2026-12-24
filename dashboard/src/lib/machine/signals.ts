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
