// Descaling and cleaning history, from the care events and the machine's reminders.

import { CARE_CLEANING, CARE_DESCALING, isCare } from "./products";
import { daysBetween, localParts } from "./time";
import type { CareSession, DueEpisode } from "./types/overview";

const DAY_S = 86_400;

export const CARE_REPEAT_S = DAY_S;

/**
 * Drops a care event that repeats one of the same code within a day: the
 * monitor records some programmes twice. `rows` must be in time order; brews
 * pass through.
 */
export function collapseCare<T extends { ts: number; code: number }>(rows: T[]): T[] {
  const kept = new Map<number, number>();
  return rows.filter((r) => {
    if (!isCare(r.code)) return true;
    const previous = kept.get(r.code);
    if (previous !== undefined && r.ts - previous < CARE_REPEAT_S) return false;
    kept.set(r.code, r.ts);
    return true;
  });
}

/** The reminders clear for up to a minute each time the machine wakes. */
const FLAP_S = 120;

/** Care events are dated to the minute and can precede the second the reminder clears. */
const CLEAR_SLACK_S = 900;

export interface CareRow {
  ts: number;
  code: number;
  /** Brews counted up to this event. */
  brewsBefore: number;
}

/**
 * Descaling and cleaning run together, and the machine can report one
 * programme twice: events within 24 h of a session's first are that session.
 * `rows` are sorted by time; other codes are skipped.
 */
export function groupCare<T extends { ts: number; code: number }>(rows: T[]): T[][] {
  const groups: T[][] = [];
  for (const r of rows) {
    if (r.code !== CARE_CLEANING && r.code !== CARE_DESCALING) continue;
    const group = groups[groups.length - 1];
    if (group && r.ts - group[0]!.ts < DAY_S) group.push(r);
    else groups.push([r]);
  }
  return groups;
}

/** Care sessions dated, and compared with the one before, at their last programme. */
export function careSessions(rows: CareRow[]): CareSession[] {
  const groups = groupCare(rows);
  return groups.map((group, i) => {
    const last = group[group.length - 1]!;
    const previous = groups[i - 1]?.at(-1);
    return {
      ts: last.ts,
      descaling: group.some((r) => r.code === CARE_DESCALING),
      cleaning: group.some((r) => r.code === CARE_CLEANING),
      days: previous ? daysBetween(localParts(previous.ts).date, localParts(last.ts).date) : null,
      brews: previous ? last.brewsBefore - previous.brewsBefore : null,
    };
  });
}

export interface ReminderEdge {
  run: number;
  bit: number;
  active: number;
  ts: number;
}

/**
 * Merges the reminder edges of all bits into episodes that end with a care
 * event. The machine raises a reminder again at every wake and the monitor at
 * every start, so shorter breaks do not end one. `edges` are sorted by time,
 * and `runEnds` gives each run's last signal; only the newest run can still
 * be asking.
 */
export function dueEpisodes(edges: ReminderEdge[], runEnds: Map<number, number>, newestRun: number | null, care: number[]): DueEpisode[] {
  const spans: DueEpisode[] = [];
  const active = new Set<number>();
  let run: number | null = null;
  const close = (ts: number) => {
    const span = spans[spans.length - 1];
    if (span && span.to === null) span.to = ts;
    active.clear();
  };
  for (const e of edges) {
    if (e.run !== run) {
      if (run !== null) close(runEnds.get(run) ?? e.ts);
      run = e.run;
    }
    if (e.active) {
      if (active.size === 0) spans.push({ from: e.ts, to: null });
      active.add(e.bit);
    } else if (active.delete(e.bit) && active.size === 0) {
      close(e.ts);
    }
  }
  if (run !== null && run !== newestRun) close(runEnds.get(run)!);

  const episodes: DueEpisode[] = [];
  for (const span of spans) {
    const previous = episodes[episodes.length - 1];
    if (previous && previous.to !== null && !careIn(care, previous.to, span.from)) previous.to = span.to;
    else episodes.push({ ...span });
  }
  return episodes;
}

function careIn(care: number[], cleared: number, until: number): boolean {
  return care.some((ts) => ts >= cleared - CLEAR_SLACK_S && ts <= until);
}

/** When the machine started asking, if it still is at `now`. */
export function dueSince(episodes: DueEpisode[], care: number[], now: number): number | null {
  const last = episodes[episodes.length - 1];
  if (!last) return null;
  if (last.to === null) return last.from;
  return now - last.to < FLAP_S && !careIn(care, last.to, now) ? last.from : null;
}
