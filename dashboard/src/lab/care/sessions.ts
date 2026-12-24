// Pure aggregation of care events, brews and "due" reminders into the office's
// descale-and-clean sessions.

import { brewsBetween } from "@/lib/aggregate";
import { groupCare } from "@/lib/care";
import { ALERT_BIT, CARE_CLEANING, CARE_DESCALING } from "@/lib/products";
import { daysBetween, localParts } from "@/lib/time";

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

const KINDS: CareKind[] = ["descaling", "cleaning"];
const KIND_BY_CODE: Record<number, CareKind> = { [CARE_DESCALING]: "descaling", [CARE_CLEANING]: "cleaning" };
const KIND_BY_BIT: Record<number, CareKind> = { [ALERT_BIT.decalc]: "descaling", [ALERT_BIT.cleaning]: "cleaning" };

export function careHistory({ care, brews, due, signals }: CareInput): CareHistory {
  const groups = groupCare([...care].sort((a, b) => a.ts - b.ts)).map((g) => ({
    ts: g[0]!.ts,
    end: g[g.length - 1]!.ts,
    kinds: KINDS.filter((k) => g.some((e) => KIND_BY_CODE[e.code] === k)),
  }));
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
    const kinds = [ALERT_BIT.decalc, ALERT_BIT.cleaning].filter((bit) => state.get(bit) === 1).map((bit) => KIND_BY_BIT[bit]!);
    const since = kinds.length > 0 ? firstRise(last.end, Infinity) : undefined;
    current = {
      brews: brewsBetween(brews, last.end, Infinity),
      due: since === undefined ? null : { since, brews: brewsBetween(brews, since, Infinity), kinds },
    };
  }
  return { sessions, current, remindersSince: signals?.since ?? null };
}
