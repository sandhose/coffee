import { STATUS_LABEL, type MachineStatus } from "@/lib/products";
import { DAY_FROM_H } from "@/lib/rush";
import { localParts } from "@/lib/time";
import type { MachineNow } from "@/lib/types/overview";
import { formatWhen } from "./format";

export const STATUS_COLOR: Record<MachineStatus, string> = {
  connected: "var(--status-good)",
  away: "var(--chart-other)",
  off: "var(--grid)",
  machine_alert: "var(--status-critical)",
  care: "var(--seq-6)",
  descaling: "var(--seq-6)",
  cleaning: "var(--seq-6)",
  booting: "var(--baseline)",
};

export interface MachineState {
  label: string;
  color: string;
  shape: "dot" | "ring";
  /** The board hears the machine, so its alerts are current. */
  inContact: boolean;
}

export function machineState(status: MachineStatus): MachineState {
  const off = status === "off";
  return {
    label: STATUS_LABEL[status],
    // The timeline's colour for `off` is a background tint, too faint for a dot.
    color: off ? "var(--muted-foreground)" : STATUS_COLOR[status],
    shape: off ? "ring" : "dot",
    inContact: !off && status !== "away" && status !== "booting",
  };
}

// The alerts a person can clear at the machine. Bits left out are transient
// states, or the descaling and cleaning reminders of the maintenance section.
const ACTIONS: Record<number, string> = {
  0: "Put the drip tray and grounds drawer back",
  1: "Fill the water tank",
  2: "Empty the grounds drawer",
  3: "Empty the drip tray",
  4: "Put the drip tray and grounds drawer back",
  5: "Put the coffee spout back",
  6: "Put the rear cover back",
  8: "Fill the water system",
  10: "Add beans",
  20: "Close the powder cover",
  21: "Add ground coffee",
  30: "Check the error on its display",
  40: "Close the tap",
};

/** What to do about the active alert bits, each action once. */
export function alertActions(bits: number[]): string[] {
  return [...new Set(bits.flatMap((b) => ACTIONS[b] ?? []))];
}

export interface MachineReading extends MachineState {
  /** "today 09:12"; times before the shared hours are not told apart. */
  since: string;
  /** What to do at the machine, or that there is nothing to do. */
  detail: string;
  /** Someone can act on `detail` now. */
  urgent: boolean;
}

/** What the page says about the machine's present state, wherever it says it. */
export function readMachine({ status, since, alerts }: MachineNow, now: number): MachineReading {
  const state = machineState(status);
  const actions = alertActions(alerts).join(" · ");
  const when = status === "off" ? "when it went off" : "at last contact";
  const early = localParts(since).hour < DAY_FROM_H;
  let detail = state.inContact ? "Nothing to refill or empty" : `Nothing to refill or empty ${when}`;
  if (actions) detail = state.inContact ? actions : `${when[0]!.toUpperCase()}${when.slice(1)}: ${actions}`;
  else if (status === "machine_alert") detail = "See the message on its display";
  return {
    ...state,
    since: early ? formatWhen(since, now).replace(/\d\d:\d\d$/, `before 0${DAY_FROM_H}:00`) : formatWhen(since, now),
    detail,
    urgent: state.inContact && actions !== "",
  };
}
