import { brewsBetween } from "@/lib/aggregate";
import { careSessions, dueEpisodes, dueSince, type ReminderEdge } from "@/lib/care";
import { recentWeeksWorkdayMean } from "@/lib/incomplete";
import { statusPoints } from "@/lib/machine/away";
import { activeAlerts, type StoredSignal } from "@/lib/machine/signals";
import { brewsByDate, periodStats, windowStart } from "@/lib/periods";
import { ALERT_BIT, CARE_CLEANING, CARE_DESCALING, CARE_FILTER, cupsOf, isCare } from "@/lib/products";
import { median } from "@/lib/stats";
import { localParts, midnightUtc } from "@/lib/time";
import type { MachineSummary, Overview } from "@/lib/types/overview";
import { allEvents, allSignals, cachedUntilChange, missingBrews, nowS, primaryMachine, toItem, type EventRow } from "./db";

/** Full weeks behind the overview's mean per workday. */
const WORKDAY_WEEKS = 12;

/** Last signal of each run, in the order the runs were heard from. */
function runEnds(signals: StoredSignal[]): Map<number, number> {
  const runs = new Map<number, { end: number; receivedMs: number }>();
  for (const s of signals) {
    const run = runs.get(s.run);
    runs.set(s.run, { end: Math.max(s.ts, run?.end ?? 0), receivedMs: Math.max(s.receivedMs, run?.receivedMs ?? 0) });
  }
  return new Map([...runs].sort(([, a], [, b]) => a.receivedMs - b.receivedMs).map(([run, { end }]) => [run, end]));
}

function perMachine(brews: EventRow[], undated: Omit<EventRow, "ts">[], primary: number | null): MachineSummary[] {
  const machines = new Map<number, MachineSummary>();
  const add = (e: Omit<EventRow, "ts">, ts: number | null) => {
    const m = machines.get(e.machine) ?? { loaner: e.machine !== primary, brews: 0, first: ts, last: ts };
    machines.set(e.machine, { ...m, brews: m.brews + e.n, last: ts ?? m.last });
  };
  for (const e of brews) add(e, e.ts);
  for (const e of undated) add(e, null);
  return [...machines.values()].sort((a, b) => b.brews - a.brews);
}

export async function getOverview(db: D1Database): Promise<Overview> {
  const { brews, careTimes, maintenance, ...settled } = await cachedUntilChange(db, "overview", async (today) => {
    const [events, signals, primary, gaps] = await Promise.all([allEvents(db), allSignals(db), primaryMachine(db), missingBrews(db)]);
    const dated = events.dated.filter((e) => !isCare(e.code));
    const undated = events.undated.filter((e) => !isCare(e.code));
    const every = [...dated, ...undated];
    const undatedBrews = undated.reduce((a, e) => a + e.n, 0);
    const last = dated.at(-1);

    const since = midnightUtc(windowStart(today));
    const brews = dated.filter((e) => e.ts >= since).map((e) => ({ ts: e.ts, n: e.n }));
    const perDay = brewsByDate(brews);

    const programmes = events.dated
      .filter((e) => e.code === CARE_CLEANING || e.code === CARE_DESCALING)
      .map((e) => ({ ts: e.ts, code: e.code, brewsBefore: brewsBetween(dated, -Infinity, e.ts) }));
    const careTimes = programmes.map((r) => r.ts);
    const sessions = careSessions(programmes);

    // Only runs that heard the machine's alerts can tell whether it asks for care.
    const hearing = new Set(signals.filter((s) => s.bit !== null).map((s) => s.run));
    const ends = runEnds(signals.filter((s) => hearing.has(s.run)));
    const reminders = signals.filter(
      (s): s is StoredSignal & ReminderEdge => s.bit === ALERT_BIT.decalc || s.bit === ALERT_BIT.cleaning,
    );
    const status = statusPoints(signals, events.dated, Infinity, Infinity).at(-1);

    return {
      brews,
      careTimes,
      firstDate: dated[0] ? localParts(dated[0].ts).date : null,
      allTime: {
        brews: every.reduce((a, e) => a + e.n, 0),
        cups: every.reduce((a, e) => a + e.n * cupsOf(e.code), 0),
        perWorkday: recentWeeksWorkdayMean(WORKDAY_WEEKS, today, (d) => perDay.get(d) ?? 0),
      },
      undated: undatedBrews,
      gaps,
      lastBrew: last ? toItem(last, primary) : null,
      machine: status ? { status: status.status, since: status.ts, alerts: activeAlerts(signals) } : null,
      maintenance: {
        sessions,
        due: dueEpisodes(reminders, ends, [...ends.keys()].at(-1) ?? null, careTimes),
        brewsSince: brewsBetween(dated, -Infinity, Infinity) - (programmes.at(-1)?.brewsBefore ?? 0),
        medianDays: median(sessions.flatMap((s) => (s.days === null ? [] : [s.days]))),
        medianBrews: median(sessions.flatMap((s) => (s.brews === null ? [] : [s.brews]))),
        lastFilterChange: events.dated.findLast((e) => e.code === CARE_FILTER)?.ts ?? null,
      },
      machines: perMachine(dated, undated, primary),
    };
  });

  const now = nowS();
  return {
    now,
    today: localParts(now).date,
    periods: periodStats(brews, now),
    ...settled,
    maintenance: { ...maintenance, dueSince: dueSince(maintenance.due, careTimes, now) },
  };
}
