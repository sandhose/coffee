// Pure aggregation of care events, brews and "due" reminders into the office's
// descale-and-clean sessions.

import { CARE_CLEANING, CARE_DESCALING } from "@/lib/products";
import { daysBetween, localParts } from "@/lib/time";

export const DECALC_ALERT = 33;
export const CLEANING_ALERT = 34;

/** Events of one session, and repeats of one code, fall within this span. */
const SESSION_S = 86_400;

export type CareKind = "descaling" | "cleaning";

export interface CareInput {
  care: { ts: number; code: number }[];
  brews: { ts: number; n: number }[];
  /** Transitions of the two "due" alert bits, in time order. */
  due: { ts: number; run: number; bit: number; active: number }[];
  /** Time and run of the first and latest signal of any kind. */
  signals: { since: number; newestRun: number } | null;
}

export interface CareSession {
  /** First care event of the session. */
  ts: number;
  end: number;
  /** Paris date of `ts`. */
  date: string;
  kinds: CareKind[];
  /** Null for the first recorded session. */
  brewsSincePrevious: number | null;
  daysSincePrevious: number | null;
  /** First "due" reminder since the previous session; absent when reminders were not recorded for that whole time. */
  dueSince?: number;
  /** Calendar days from `dueSince` to the session. */
  overdueDays?: number;
  brewsWhileDue?: number;
}

export interface CurrentInterval {
  brews: number;
  /** Set while the machine is asking for care; `since` is the first reminder after the last session. */
  due: { since: number; brews: number; kinds: CareKind[] } | null;
}

export interface CareHistory {
  sessions: CareSession[];
  current: CurrentInterval | null;
  /** When reminders started being recorded. */
  remindersSince: number | null;
}

const KIND_BY_CODE: Record<number, CareKind> = { [CARE_DESCALING]: "descaling", [CARE_CLEANING]: "cleaning" };
const KIND_BY_BIT: Record<number, CareKind> = { [DECALC_ALERT]: "descaling", [CLEANING_ALERT]: "cleaning" };

function brewsBetween(brews: CareInput["brews"], after: number, upTo: number): number {
  let sum = 0;
  for (const b of brews) if (b.ts > after && b.ts <= upTo) sum += b.n;
  return sum;
}

function groupSessions(care: CareInput["care"]): { ts: number; end: number; kinds: CareKind[] }[] {
  const groups: { ts: number; end: number; kinds: Set<CareKind> }[] = [];
  for (const e of [...care].sort((a, b) => a.ts - b.ts)) {
    const kind = KIND_BY_CODE[e.code];
    if (!kind) continue;
    const last = groups.at(-1);
    if (last && e.ts - last.ts < SESSION_S) {
      last.end = e.ts;
      last.kinds.add(kind);
    } else {
      groups.push({ ts: e.ts, end: e.ts, kinds: new Set([kind]) });
    }
  }
  return groups.map((g) => ({ ...g, kinds: (["descaling", "cleaning"] as const).filter((k) => g.kinds.has(k)) }));
}

export function careHistory({ care, brews, due, signals }: CareInput): CareHistory {
  const groups = groupSessions(care);
  const firstRise = (after: number, upTo: number) =>
    due.find((d) => d.active === 1 && d.ts > after && d.ts <= upTo)?.ts;

  const sessions = groups.map((g, i): CareSession => {
    const session: CareSession = {
      ts: g.ts,
      end: g.end,
      date: localParts(g.ts).date,
      kinds: g.kinds,
      brewsSincePrevious: null,
      daysSincePrevious: null,
    };
    const prev = groups[i - 1];
    if (!prev) return session;
    session.brewsSincePrevious = brewsBetween(brews, prev.end, g.ts);
    session.daysSincePrevious = daysBetween(localParts(prev.ts).date, session.date);
    const since = signals && signals.since <= prev.end ? firstRise(prev.end, g.ts) : undefined;
    if (since !== undefined) {
      session.dueSince = since;
      session.overdueDays = daysBetween(localParts(since).date, session.date);
      session.brewsWhileDue = brewsBetween(brews, since, g.ts);
    }
    return session;
  });

  const last = groups.at(-1);
  let current: CurrentInterval | null = null;
  if (last) {
    // Only the newest board run can say a reminder is still up: an older run
    // may never have reported that it cleared.
    const state = new Map<number, number>();
    for (const d of due) if (d.run === signals?.newestRun) state.set(d.bit, d.active);
    const kinds = [DECALC_ALERT, CLEANING_ALERT].filter((bit) => state.get(bit) === 1).map((bit) => KIND_BY_BIT[bit]!);
    const since = kinds.length > 0 ? firstRise(last.end, Infinity) : undefined;
    current = {
      brews: brewsBetween(brews, last.end, Infinity),
      due: since === undefined ? null : { since, brews: brewsBetween(brews, since, Infinity), kinds },
    };
  }
  return { sessions, current, remindersSince: signals?.since ?? null };
}

export function median(values: number[]): number | null {
  if (values.length === 0) return null;
  const s = [...values].sort((a, b) => a - b);
  const mid = s.length >> 1;
  return s.length % 2 ? s[mid]! : (s[mid - 1]! + s[mid]!) / 2;
}
