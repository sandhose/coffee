// Everything the supplies variants show, from a machine log.

import { addDays, localParts, midnightUtc } from "@/lib/time";
import { MERGE_GAP_S, brewsBetween, type Incident, type MachineLog, type SupplyKind } from "./incidents";

/** In the order that decides which one a moment with several alerts counts for. */
export const KINDS: SupplyKind[] = ["grounds", "water", "tray", "beans"];

/** The grounds counter restarts when the drawer is out this long; a one-second pull did not restart it. */
const DRAWER_RESET_S = 5;

export interface Brew {
  at: number;
  n: number;
}

export interface SupplyIncident extends Incident {
  /** The same need as the previous incident, raised again when the machine was switched back on. */
  continues: boolean;
}

export interface DayUse {
  date: string;
  /** Seconds. `on` includes care programmes and blocked time. */
  on: number;
  care: number;
  blocked: Record<SupplyKind, number>;
}

/** Brews made between two needs of the same supply. */
export interface Interval {
  /** When the need arose. */
  at: number;
  brews: number;
}

export interface SuppliesSummary {
  observedSince: number;
  state: MachineLog["state"];
  /** Start of the current on or off period. */
  stateSince: number | null;
  /** Oldest first. */
  incidents: SupplyIncident[];
  intervals: Record<SupplyKind, Interval[]>;
  /** Brews since each supply was last seen to; null when it never was. */
  since: Record<SupplyKind, Interval | null>;
  /** Brews since `observedSince` by Paris hour and by weekday, Monday first. */
  brewsByHour: number[];
  brewsByWeekday: number[];
}

/**
 * Emptying the grounds takes the drawer out, which raises the tray alert: such
 * a tray incident becomes part of the grounds one, which lasts until the drawer is back.
 */
export function foldDrawer(incidents: Incident[], brews: Brew[]): SupplyIncident[] {
  const out: SupplyIncident[] = [];
  const lastByKind = new Map<SupplyKind, SupplyIncident>();
  const grounds = incidents.filter((i) => i.kind === "grounds").map((i) => ({ ...i }));
  const rest: Incident[] = [];
  for (const incident of incidents) {
    if (incident.kind === "grounds") continue;
    const host =
      incident.kind === "tray" &&
      grounds.find((g) => incident.start >= g.start && (g.end === null || incident.start <= g.end + MERGE_GAP_S));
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

export function summarise(log: MachineLog, brews: Brew[]): SuppliesSummary | null {
  const observedSince = log.on[0]?.start;
  if (observedSince === undefined) return null;
  const incidents = foldDrawer(log.incidents, brews);

  const resets: Record<SupplyKind, number[]> = { water: [], grounds: [], tray: [], beans: [] };
  for (const i of incidents) resets[i.kind].push(i.start);
  for (const i of log.incidents) {
    if (i.kind === "tray" && i.end !== null && i.end - i.start >= DRAWER_RESET_S) resets.grounds.push(i.start);
  }
  const lastReset = (kind: SupplyKind, before: number) => {
    const past = resets[kind].filter((t) => t < before);
    return past.length ? Math.max(...past) : null;
  };

  const intervals: SuppliesSummary["intervals"] = { water: [], grounds: [], tray: [], beans: [] };
  for (const i of incidents) {
    const from = lastReset(i.kind, i.start);
    if (from !== null && !i.continues) intervals[i.kind].push({ at: i.start, brews: brewsBetween(brews, from, i.start) });
  }
  const sinceLast = (kind: SupplyKind): Interval | null => {
    const at = lastReset(kind, Infinity);
    return at === null ? null : { at, brews: brewsBetween(brews, at, Infinity) };
  };

  const brewsByHour = Array.from({ length: 24 }, () => 0);
  const brewsByWeekday = Array.from({ length: 7 }, () => 0);
  for (const b of brews) {
    if (b.at < observedSince) continue;
    const l = localParts(b.at);
    brewsByHour[l.hour]! += b.n;
    brewsByWeekday[l.weekday]! += b.n;
  }

  const lastOn = log.on[log.on.length - 1]!;
  return {
    observedSince,
    state: log.state,
    stateSince: log.state === "off" ? lastOn.end : log.state === "unknown" ? null : lastOn.start,
    incidents,
    intervals,
    since: { water: sinceLast("water"), grounds: sinceLast("grounds"), tray: sinceLast("tray"), beans: sinceLast("beans") },
    brewsByHour,
    brewsByWeekday,
  };
}

interface ClosedSpan {
  start: number;
  end: number;
}

/** Seconds of [lo, hi) covered by at least one span. */
export function covered(spans: ClosedSpan[], lo: number, hi: number): number {
  let total = 0;
  let reach = lo;
  for (const s of [...spans].sort((a, b) => a.start - b.start)) {
    const start = Math.max(s.start, reach);
    const end = Math.min(s.end, hi);
    if (end <= start) continue;
    total += end - start;
    reach = end;
  }
  return total;
}

/** How each Paris day of the log was spent; a moment with several alerts counts once. */
export function dayUse(log: MachineLog, incidents: Incident[], now: number): DayUse[] {
  const first = log.on[0]?.start;
  if (first === undefined) return [];
  const closed = (spans: { start: number; end: number | null }[]) => spans.map((s) => ({ start: s.start, end: s.end ?? now }));
  const on = closed(log.on);
  const care = closed(log.care);
  const byKind = KINDS.map((kind) => closed(incidents.filter((i) => i.kind === kind)));
  const days: DayUse[] = [];
  const today = localParts(now).date;
  for (let date = localParts(first).date; date <= today; date = addDays(date, 1)) {
    const lo = midnightUtc(date);
    const hi = midnightUtc(addDays(date, 1));
    const blocked = { water: 0, grounds: 0, tray: 0, beans: 0 };
    let before = 0;
    KINDS.forEach((kind, k) => {
      const upTo = covered(byKind.slice(0, k + 1).flat(), lo, hi);
      blocked[kind] = upTo - before;
      before = upTo;
    });
    days.push({ date, on: covered(on, lo, hi), care: covered(care, lo, hi), blocked });
  }
  return days;
}

export function quantile(values: number[], q: number): number | null {
  if (!values.length) return null;
  const sorted = [...values].sort((a, b) => a - b);
  const pos = (sorted.length - 1) * q;
  const lo = Math.floor(pos);
  return sorted[lo]! + (sorted[Math.ceil(pos)]! - sorted[lo]!) * (pos - lo);
}

export interface GroundsForecast {
  /** Median, 10th and 90th percentile of the brews it took to fill the drawer. */
  usual: number;
  low: number;
  high: number;
  /** Brews since the drawer was last emptied. */
  made: number;
  left: number;
  full: boolean;
}

const MIN_INTERVALS = 5;

/** Null until the drawer filled up often enough. The spread leaves out the odd interval where brews went missing. */
export function groundsForecast(summary: SuppliesSummary): GroundsForecast | null {
  const past = summary.intervals.grounds.map((i) => i.brews);
  const since = summary.since.grounds;
  if (past.length < MIN_INTERVALS || !since) return null;
  const usual = quantile(past, 0.5)!;
  const last = summary.incidents.filter((i) => i.kind === "grounds").at(-1);
  // An alert that the shutdown cut short is only known to be solved once the machine is back on without it.
  const full = last?.endedBy === "ongoing" || (last?.endedBy === "machine_off" && summary.state === "off" && since.at === last.start);
  return {
    usual,
    low: Math.round(quantile(past, 0.1)!),
    high: Math.round(quantile(past, 0.9)!),
    made: since.brews,
    left: full ? 0 : Math.max(0, Math.round(usual - since.brews)),
    full,
  };
}
