// The machine's day as spans: its state, and the stops when it could not brew.

import { statusSegments, type StatusPoint, type StatusSegment } from "../aggregate";
import type { MachineStatus } from "../products";
import type { Incident } from "./incidents";
import { CARE_STATUSES, type SupplyKind } from "./signals";

/** `away`: out of the monitor's reach, or the monitor is starting; `offline`: the monitor is down. Nothing is known in either. */
export type MachineState = "on" | "off" | "care" | "away" | "offline";

export interface MachineSpan {
  from: number;
  to: number;
  state: MachineState;
}

/** A time the machine could not brew: incidents that overlap make one stop. */
export interface Stop {
  from: number;
  to: number;
  reasons: SupplyKind[];
  /** The machine went off with the alert still up, so nobody is known to have dealt with it. */
  abandoned: boolean;
}

export const REASON_LABEL: Record<SupplyKind, string> = {
  water: "Water tank empty",
  grounds: "Grounds drawer full",
  tray: "Drip tray out",
  beans: "No beans",
};

export function stateOf(status: MachineStatus): MachineState {
  if (CARE_STATUSES.has(status)) return "care";
  if (status === "connected" || status === "machine_alert") return "on";
  return status === "off" || status === "offline" ? status : "away";
}

/** The machine's states within [start, min(end, now)), from the points of `statusPoints`. */
export function machineSpans(points: StatusPoint[], start: number, end: number, now: number): MachineSpan[] {
  return spansOf(statusSegments(points, start, end, now));
}

/** The machine's states during `segments`, which are in time order. */
export function spansOf(segments: StatusSegment[]): MachineSpan[] {
  const out: MachineSpan[] = [];
  for (const { from, to, status } of segments) {
    const state = stateOf(status);
    const last = out.at(-1);
    if (last?.state === state && last.to === from) last.to = to;
    else out.push({ from, to, state });
  }
  return out;
}

/** The stops that `incidents`, in order of their start, add up to. */
export function stopsOf(incidents: Incident[], now: number): Stop[] {
  const out: Stop[] = [];
  for (const i of incidents) {
    const to = i.end ?? now;
    const abandoned = i.endedBy === "machine_off";
    const last = out.at(-1);
    if (last && i.start <= last.to) {
      last.to = Math.max(last.to, to);
      last.abandoned ||= abandoned;
      if (!last.reasons.includes(i.kind)) last.reasons.push(i.kind);
    } else out.push({ from: i.start, to, reasons: [i.kind], abandoned });
  }
  return out;
}

/** The parts of `spans` within [start, end). */
export function clip<T extends { from: number; to: number }>(spans: T[], start: number, end: number): T[] {
  return spans.map((s) => ({ ...s, from: Math.max(s.from, start), to: Math.min(s.to, end) })).filter((s) => s.to > s.from);
}

export function totalSeconds(spans: { from: number; to: number }[]): number {
  return spans.reduce((sum, s) => sum + s.to - s.from, 0);
}
