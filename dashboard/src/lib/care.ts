// Descaling and cleaning history, from the care events and the machine's reminders.

import { brewsBetween } from "./aggregate";
import { ALERT_BIT, CARE_CLEANING, CARE_DESCALING, isCare } from "./products";
import { daysBetween, localParts } from "./time";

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

export type CareKind = "descaling" | "cleaning";

const KINDS: CareKind[] = ["descaling", "cleaning"];
const KIND_BY_CODE: Record<number, CareKind> = { [CARE_DESCALING]: "descaling", [CARE_CLEANING]: "cleaning" };
const KIND_BY_BIT: Record<number, CareKind> = { [ALERT_BIT.decalc]: "descaling", [ALERT_BIT.cleaning]: "cleaning" };

/** One visit to look after the machine: the descaling and cleaning programmes run within a day. */
export interface CareSession {
  /** Start of its first programme; the session is dated at it. */
  ts: number;
  /** Its last programme. */
  end: number;
  /** Paris date of `ts`. */
  date: string;
  kinds: CareKind[];
  /** Calendar days from the previous session's date, and brews after its end; null on the first. */
  daysSincePrevious: number | null;
  brewsSincePrevious: number | null;
  /** When the reminder it answered came up; absent when reminders were not recorded for the whole interval. */
  dueSince?: number;
  /** Calendar days from `dueSince` to the session. */
  daysWhileDue?: number;
  brewsWhileDue?: number;
}

/** A stretch during which the machine asked for descaling or cleaning. */
export interface DueEpisode {
  from: number;
  /** Null while the machine is still asking. */
  to: number | null;
  kinds: CareKind[];
}

export interface CareHistory {
  sessions: CareSession[];
  /** Reminders, oldest first. */
  due: DueEpisode[];
  /** Brews since the last session. */
  brewsSince: number;
  /** Brews since the last reminder came up, which `dueSince` tells whether it is still up. */
  brewsSinceDue: number;
  /** Times of all programmes, for `dueSince`. */
  careTimes: number[];
  /** When reminders started being recorded. */
  remindersSince: number | null;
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

export interface CareInput {
  care: { ts: number; code: number }[];
  brews: { ts: number; n: number }[];
  edges: ReminderEdge[];
  /** Last signal of each run that heard the machine's alerts, the newest run last. */
  runEnds: Map<number, number>;
  remindersSince: number | null;
}

/** Everything the page says about care. All lists are in time order. */
export function careHistory({ care, brews, edges, runEnds, remindersSince }: CareInput): CareHistory {
  const groups = groupCare(care);
  const careTimes = groups.flat().map((e) => e.ts);
  const due = dueEpisodes(edges, runEnds, [...runEnds.keys()].at(-1) ?? null, careTimes);
  const sessions = groups.map((g, i): CareSession => {
    const { ts } = g[0]!;
    const end = g.at(-1)!.ts;
    const date = localParts(ts).date;
    const kinds = KINDS.filter((k) => g.some((e) => KIND_BY_CODE[e.code] === k));
    const previous = groups[i - 1];
    if (!previous) return { ts, end, date, kinds, daysSincePrevious: null, brewsSincePrevious: null };
    const since = previous.at(-1)!.ts;
    const session: CareSession = {
      ts,
      end,
      date,
      kinds,
      daysSincePrevious: daysBetween(localParts(previous[0]!.ts).date, date),
      brewsSincePrevious: brewsBetween(brews, since, ts - 1),
    };
    const reminder = remindersSince !== null && remindersSince <= since ? due.find((e) => e.from > since && e.from <= end) : undefined;
    if (reminder) {
      session.dueSince = reminder.from;
      session.daysWhileDue = daysBetween(localParts(reminder.from).date, date);
      session.brewsWhileDue = brewsBetween(brews, reminder.from, ts - 1);
    }
    return session;
  });
  return {
    sessions,
    due,
    brewsSince: brewsBetween(brews, sessions.at(-1)?.end ?? -Infinity, Infinity),
    brewsSinceDue: brewsBetween(brews, due.at(-1)?.from ?? Infinity, Infinity),
    careTimes,
    remindersSince,
  };
}

/** "Descaling and cleaning", or the one that ran. */
export function kindsLabel(kinds: CareKind[]): string {
  const text = kinds.join(" and ");
  return text.charAt(0).toUpperCase() + text.slice(1);
}

export interface ReminderEdge {
  run: number;
  bit: number;
  active: number;
  ts: number;
}

const union = (a: CareKind[], b: CareKind[]) => KINDS.filter((k) => a.includes(k) || b.includes(k));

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
      if (active.size === 0) spans.push({ from: e.ts, to: null, kinds: [] });
      const span = spans.at(-1)!;
      span.kinds = union(span.kinds, [KIND_BY_BIT[e.bit]!]);
      active.add(e.bit);
    } else if (active.delete(e.bit) && active.size === 0) {
      close(e.ts);
    }
  }
  if (run !== null && run !== newestRun) close(runEnds.get(run)!);

  const episodes: DueEpisode[] = [];
  for (const span of spans) {
    const previous = episodes[episodes.length - 1];
    if (previous && previous.to !== null && !careIn(care, previous.to, span.from)) {
      previous.to = span.to;
      previous.kinds = union(previous.kinds, span.kinds);
    } else episodes.push({ ...span });
  }
  return episodes;
}

function careIn(care: number[], cleared: number, until: number): boolean {
  return care.some((ts) => ts >= cleared - CLEAR_SLACK_S && ts <= until);
}

/** When the machine started asking for care, if it still is at `now`. */
export function dueSince(episodes: DueEpisode[], care: number[], now: number): number | null {
  const last = episodes[episodes.length - 1];
  if (!last) return null;
  if (last.to === null) return last.from;
  return now - last.to < FLAP_S && !careIn(care, last.to, now) ? last.from : null;
}
