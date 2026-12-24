// Turns the board's raw alert and status transitions into the times someone
// had to do something for the machine to make coffee again.

import { brewsBetween, type StatusPoint } from "../aggregate";
import type { ExplicitRuns } from "./firmware";
import { FLAP_S, SUPPLY_OF_BIT, type Signal, type SupplyKind } from "./signals";
import { stateOf, type MachineState } from "./spans";

/** `lost`: the monitor restarted before it saw the end, and did not say afterwards that the alert was clear. */
export type IncidentEnd = "fixed" | "machine_off" | "ongoing" | "lost";

/** One supply that needed someone, from its alert until the alert cleared. Overlapping ones add up to a `Stop`. */
export interface Incident {
  kind: SupplyKind;
  start: number;
  /** Null while ongoing. */
  end: number | null;
  endedBy: IncidentEnd;
  /** Brews since the previous incident of the same kind began; null for the first. */
  brewsSincePrevious: number | null;
}

export interface Span {
  start: number;
  /** Null while it lasts. */
  end: number | null;
}

export interface MachineLog {
  incidents: Incident[];
  /** When the machine was heard switched on, care programmes included. */
  on: Span[];
  care: Span[];
  /** What the machine is in now. */
  state: MachineState;
}

const KINDS: SupplyKind[] = ["water", "grounds", "tray", "beans"];

/**
 * The machine drops its alerts this shortly before the board loses it, at most.
 * Firmware that says `machine_off` holds these back.
 */
const SHUTDOWN_CLEAR_S = 20;

/** The spans of `points` in one of `states`; the last one is open while it lasts. */
function spansIn(points: StatusPoint[], states: MachineState[]): Span[] {
  const out: Span[] = [];
  for (const { ts, status } of points) {
    const inside = states.includes(stateOf(status));
    const last = out.at(-1);
    const open = last?.end === null;
    if (inside && !open) out.push({ start: ts, end: null });
    else if (!inside && open) last.end = ts;
  }
  return out;
}

/** `signals` are all there are, in time order, `points` what `statusPoints` made of them, and `explicit` what it was given. */
export function buildLog(signals: Signal[], points: StatusPoint[], brews: { ts: number; n: number }[], explicit: ExplicitRuns): MachineLog {
  const stateAt = new Map(points.map((p) => [p.ts, stateOf(p.status)]));
  const raw: Incident[] = [];
  const levels = new Set<number>();
  const open = new Map<SupplyKind, Incident>();
  // Incidents a restart cut short, until the new run tells the level of their alerts.
  const unheard = new Map<SupplyKind, Incident>();
  let state: MachineState = "away";
  let run: number | null = null;
  // The alerts the board reports are those from before the shutdown until it refreshes them.
  let stale = false;

  const close = (ts: number, by: IncidentEnd, kinds: SupplyKind[]) => {
    for (const kind of kinds) {
      const incident = open.get(kind);
      if (!incident) continue;
      incident.end = ts;
      incident.endedBy = by;
      open.delete(kind);
    }
  };

  for (let i = 0; i < signals.length; ) {
    const ts = signals[i]!.ts;
    if (run !== null && signals[i]!.run !== run) {
      for (const [kind, incident] of open) unheard.set(kind, incident);
      close(signals[i - 1]!.ts, "lost", KINDS);
      levels.clear();
    }
    run = signals[i]!.run;
    // Signals of the same second are one refresh of the alert mask.
    let refreshed = false;
    const cleared = new Set<SupplyKind>();
    for (; i < signals.length && signals[i]!.ts === ts && signals[i]!.run === run; i++) {
      const { bit, active } = signals[i]!;
      if (bit === null) continue;
      refreshed = true;
      if (active) levels.add(bit);
      else {
        levels.delete(bit);
        if (SUPPLY_OF_BIT.has(bit)) cleared.add(SUPPLY_OF_BIT.get(bit)!);
      }
    }
    state = stateAt.get(ts) ?? state;
    if (state === "off") {
      unheard.clear();
      if (stateAt.has(ts)) {
        close(ts, "machine_off", KINDS);
        if (!explicit.has(run))
          for (const incident of raw) if (incident.endedBy === "fixed" && ts - incident.end! <= SHUTDOWN_CLEAR_S) incident.endedBy = "machine_off";
      }
      stale = true;
      continue;
    }
    if (refreshed) stale = false;

    const active = new Set<SupplyKind>();
    // A care programme freezes the alerts it started with.
    if (state !== "care" && !stale) for (const bit of levels) if (SUPPLY_OF_BIT.has(bit)) active.add(SUPPLY_OF_BIT.get(bit)!);
    close(ts, "fixed", KINDS.filter((k) => !active.has(k)));
    for (const kind of cleared) {
      const incident = unheard.get(kind);
      if (incident && !active.has(kind)) Object.assign(incident, { end: ts, endedBy: "fixed" });
      unheard.delete(kind);
    }
    for (const kind of active) {
      unheard.delete(kind);
      if (open.has(kind)) continue;
      const incident: Incident = { kind, start: ts, end: null, endedBy: "ongoing", brewsSincePrevious: null };
      open.set(kind, incident);
      raw.push(incident);
    }
  }

  const incidents = mergeFlaps(raw);
  const previous = new Map<SupplyKind, number>();
  for (const incident of incidents) {
    const since = previous.get(incident.kind);
    if (since !== undefined) incident.brewsSincePrevious = brewsBetween(brews, since, incident.start);
    previous.set(incident.kind, incident.start);
  }
  return { incidents, on: spansIn(points, ["on", "care"]), care: spansIn(points, ["care"]), state };
}

function mergeFlaps(raw: Incident[]): Incident[] {
  const out: Incident[] = [];
  const last = new Map<SupplyKind, Incident>();
  for (const incident of [...raw].sort((a, b) => a.start - b.start)) {
    const before = last.get(incident.kind);
    if (before && before.end !== null && incident.start - before.end <= FLAP_S) {
      before.end = incident.end;
      before.endedBy = incident.endedBy;
      continue;
    }
    const copy = { ...incident };
    out.push(copy);
    last.set(copy.kind, copy);
  }
  return out;
}

export interface SupplyIncident extends Incident {
  /** The same need as the previous incident, raised again when the machine was switched back on. */
  continues: boolean;
}

/**
 * Emptying the grounds takes the drawer out, which raises the tray alert: such
 * a tray incident becomes part of the grounds one, which lasts until the drawer is back.
 */
export function foldDrawer(incidents: Incident[], brews: { ts: number; n: number }[]): SupplyIncident[] {
  const out: SupplyIncident[] = [];
  const lastByKind = new Map<SupplyKind, SupplyIncident>();
  const grounds = incidents.filter((i) => i.kind === "grounds").map((i) => ({ ...i }));
  const rest: Incident[] = [];
  for (const incident of incidents) {
    if (incident.kind === "grounds") continue;
    const host =
      incident.kind === "tray" &&
      grounds.find((g) => incident.start >= g.start && (g.end === null || incident.start <= g.end + FLAP_S));
    if (!host) rest.push(incident);
    else if (host.end !== null && (incident.end === null || incident.end > host.end)) {
      host.end = incident.end;
      host.endedBy = incident.endedBy;
    }
  }
  for (const incident of [...grounds, ...rest].sort((a, b) => a.start - b.start)) {
    const previous = lastByKind.get(incident.kind);
    const since = previous ? brewsBetween(brews, previous.start, incident.start) : null;
    const next = { ...incident, brewsSincePrevious: since, continues: previous?.endedBy === "machine_off" && since === 0 };
    out.push(next);
    lastByKind.set(next.kind, next);
  }
  return out;
}
