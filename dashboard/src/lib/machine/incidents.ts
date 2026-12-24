// Turns the board's raw alert and status transitions into the times someone
// had to do something for the machine to make coffee again.

import { brewsBetween } from "../aggregate";
import { ALERT_BIT } from "../products";
import { CARE_STATUSES, FLAP_S, ON_STATUSES, SUPPLY_OF_BIT, type Signal, type SupplyKind } from "./signals";

/** `lost`: the monitor restarted before it saw the end. */
export type IncidentEnd = "fixed" | "machine_off" | "ongoing" | "lost";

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
  /** When the machine was seen switched on, care programmes included. */
  on: Span[];
  care: Span[];
  /** What the newest run says now. */
  state: "on" | "off" | "care" | "unknown";
}

const KINDS: SupplyKind[] = ["water", "grounds", "tray", "beans"];

/** Alert bits `buildLog` reads; coffee_ready only shows that the machine is on. */
export const LOG_BITS = [...SUPPLY_OF_BIT.keys(), ALERT_BIT.coffeeReady, ALERT_BIT.pleaseWait];

/** The board reports `away` 5-8 s after the machine announces its shutdown with please_wait. */
const SHUTDOWN_LEAD_S = 30;
/** A longer silence without please_wait is a missed shutdown, a shorter one lost radio contact. */
const DROPOUT_MAX_S = 20 * 60;
/** The machine drops its alerts in the seconds around a shutdown. */
const SHUTDOWN_CLEAR_S = 3;

/** When the machine switched off within one run, from transitions in time order. */
function shutdowns(rows: Signal[]): Set<number> {
  const starts = new Set<number>();
  let waitingSince: number | null = null;
  rows.forEach((row, i) => {
    if (row.bit === ALERT_BIT.pleaseWait) waitingSince = row.active ? row.ts : null;
    if (row.status !== "away") return;
    if (waitingSince !== null && row.ts - waitingSince <= SHUTDOWN_LEAD_S) {
      starts.add(waitingSince);
      return;
    }
    const back = rows.slice(i + 1).find((r) => r.ts > row.ts && (r.bit !== null || ON_STATUSES.has(r.status!)));
    if (back && back.ts - row.ts > DROPOUT_MAX_S) starts.add(row.ts);
  });
  return starts;
}

export function buildLog(transitions: Signal[], brews: { ts: number; n: number }[]): MachineLog {
  const runs = new Map<number, Signal[]>();
  for (const t of transitions) {
    const rows = runs.get(t.run);
    if (rows) rows.push(t);
    else runs.set(t.run, [t]);
  }
  const ordered = [...runs.values()].map((rows) => rows.sort((a, b) => a.ts - b.ts || a.seq - b.seq));
  ordered.sort((a, b) => a[0]!.ts - b[0]!.ts);

  const raw: Incident[] = [];
  const on: Span[] = [];
  const care: Span[] = [];
  let state: MachineLog["state"] = "unknown";

  ordered.forEach((rows, r) => {
    const offAt = shutdowns(rows);
    const levels = new Set<number>();
    const open = new Map<SupplyKind, Incident>();
    let onSpan: Span | null = null;
    let careSpan: Span | null = null;
    state = "unknown";

    const close = (ts: number, by: IncidentEnd, kinds: Iterable<SupplyKind>) => {
      for (const kind of [...kinds]) {
        const incident = open.get(kind);
        if (!incident) continue;
        incident.end = ts;
        incident.endedBy = by;
        open.delete(kind);
      }
    };

    for (let i = 0; i < rows.length; ) {
      const ts = rows[i]!.ts;
      // Signals of the same second are one refresh of the alert mask.
      let sawAlert = false;
      let status: string | null = null;
      for (; i < rows.length && rows[i]!.ts === ts; i++) {
        const row = rows[i]!;
        if (row.bit !== null) {
          sawAlert = true;
          if (row.active) levels.add(row.bit);
          else levels.delete(row.bit);
        } else status = row.status;
      }

      if (offAt.has(ts)) {
        close(ts, "machine_off", KINDS);
        if (onSpan) onSpan.end = ts;
        if (careSpan) careSpan.end = ts;
        onSpan = careSpan = null;
        state = "off";
        continue;
      }
      // The mask is stale between `connected` and the first alert transition after a shutdown.
      const wakes = sawAlert || (status !== null && ON_STATUSES.has(status) && state !== "off");
      if (!onSpan) {
        if (!wakes) continue;
        onSpan = { start: ts, end: null };
        on.push(onSpan);
        state = "on";
      }
      if (status !== null && CARE_STATUSES.has(status)) {
        if (!careSpan) care.push((careSpan = { start: ts, end: null }));
        state = "care";
      } else if (careSpan && (status === "connected" || status === "machine_alert")) {
        careSpan.end = ts;
        careSpan = null;
        state = "on";
      }

      const active = new Set<SupplyKind>();
      // A care programme freezes the alerts it started with.
      if (!careSpan) for (const bit of levels) if (SUPPLY_OF_BIT.has(bit)) active.add(SUPPLY_OF_BIT.get(bit)!);
      close(ts, "fixed", KINDS.filter((k) => !active.has(k)));
      for (const kind of active) {
        if (open.has(kind)) continue;
        const incident: Incident = { kind, start: ts, end: null, endedBy: "ongoing", brewsSincePrevious: null };
        open.set(kind, incident);
        raw.push(incident);
      }
    }

    if (r < ordered.length - 1) {
      const last = rows[rows.length - 1]!.ts;
      close(last, "lost", KINDS);
      if (onSpan) (onSpan as Span).end = last;
      if (careSpan) (careSpan as Span).end = last;
    }
    for (const incident of raw) {
      if (incident.endedBy === "fixed" && [...offAt].some((t) => t >= incident.end! && t - incident.end! <= SHUTDOWN_CLEAR_S)) {
        incident.endedBy = "machine_off";
      }
    }
  });

  const incidents = mergeFlaps(raw);
  const previous = new Map<SupplyKind, number>();
  for (const incident of incidents) {
    const since = previous.get(incident.kind);
    if (since !== undefined) incident.brewsSincePrevious = brewsBetween(brews, since, incident.start);
    previous.set(incident.kind, incident.start);
  }
  return { incidents, on, care, state };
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
