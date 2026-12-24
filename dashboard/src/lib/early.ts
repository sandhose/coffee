// Few people are there before the shared hours, so an exact time then would
// single one of them out. The server blurs such times before it sends them.

import { wallClock } from "./periods";
import { DAY_FROM_H } from "./rush";
import type { TankUse } from "./machine/tank";
import type { SuppliesSummary } from "./supplies";
import { localParts } from "./time";

export function isEarly(ts: number): boolean {
  return localParts(ts).hour < DAY_FROM_H;
}

/** `ts`, or the last second before the shared hours of its day, which the page words as "before 08:00". */
export function hideEarly(ts: number): number {
  return isEarly(ts) ? wallClock(localParts(ts).date, DAY_FROM_H * 3600 - 1) : ts;
}

/** Hides both ends; a span that starts early is moved as a whole and keeps its length. */
export function hideEarlySpan<T extends { start: number; end: number | null }>(span: T): T {
  const start = hideEarly(span.start);
  return { ...span, start, end: span.end === null ? null : hideEarly(span.end + start - span.start) };
}

export function hideEarlySupplies(summary: SuppliesSummary): SuppliesSummary {
  const at = <T extends { at: number }>(x: T): T => ({ ...x, at: hideEarly(x.at) });
  const { intervals, since } = summary;
  return {
    ...summary,
    observedSince: hideEarly(summary.observedSince),
    stateSince: summary.stateSince && hideEarly(summary.stateSince),
    incidents: summary.incidents.map(hideEarlySpan),
    intervals: { water: intervals.water.map(at), grounds: intervals.grounds.map(at), tray: intervals.tray.map(at), beans: intervals.beans.map(at) },
    since: { water: since.water && at(since.water), grounds: since.grounds && at(since.grounds), tray: since.tray && at(since.tray), beans: since.beans && at(since.beans) },
    brewsByHour: summary.brewsByHour.map((n, h, all) => {
      if (h >= DAY_FROM_H) return n;
      return h === DAY_FROM_H - 1 ? all.slice(0, DAY_FROM_H).reduce((a, b) => a + b, 0) : 0;
    }),
  };
}

export function hideEarlyRefills(tank: TankUse): TankUse {
  return { ...tank, refills: tank.refills.map((r) => ({ ...r, from: hideEarly(r.from), to: r.to && hideEarly(r.to) })) };
}
