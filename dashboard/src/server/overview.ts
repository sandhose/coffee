import { dueSince } from "@/lib/care";
import { gapDates, workdayMean } from "@/lib/incomplete";
import { activeAlerts } from "@/lib/machine/signals";
import { PER_WORKDAY_WEEKS, brewsByDate, periodStats, windowStart } from "@/lib/periods";
import { CARE_FILTER, cupsOf, isCare } from "@/lib/products";
import { median } from "@/lib/stats";
import { addDays, localParts, midnightUtc } from "@/lib/time";
import type { MachineSummary, Overview } from "@/lib/types/overview";
import { allEvents, allSignals, cachedUntilChange, careLog, machineStatus, missingBrews, nowS, primaryMachine, toItem, type EventRow } from "./db";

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
    const [events, signals, primary, gaps, care] = await Promise.all([allEvents(db), allSignals(db), primaryMachine(db), missingBrews(db), careLog(db)]);
    const dated = events.dated.filter((e) => !isCare(e.code));
    const undated = events.undated.filter((e) => !isCare(e.code));
    const every = [...dated, ...undated];
    const undatedBrews = undated.reduce((a, e) => a + e.n, 0);
    const last = dated.at(-1);

    const since = midnightUtc(windowStart(today));
    const brews = dated.filter((e) => e.ts >= since).map((e) => ({ ts: e.ts, n: e.n }));
    const perDay = brewsByDate(brews);

    const { sessions, due, brewsSince, careTimes } = care;
    const status = (await machineStatus(db)).at(-1);

    return {
      brews,
      careTimes,
      firstDate: dated[0] ? localParts(dated[0].ts).date : null,
      allTime: {
        brews: every.reduce((a, e) => a + e.n, 0),
        cups: every.reduce((a, e) => a + e.n * cupsOf(e.code), 0),
        perWorkday: workdayMean(addDays(today, -7 * PER_WORKDAY_WEEKS), today, gapDates(gaps), (d) => perDay.get(d) ?? 0),
      },
      undated: undatedBrews,
      gaps,
      lastBrew: last ? toItem(last, primary) : null,
      machine: status ? { status: status.status, since: status.ts, alerts: activeAlerts(signals) } : null,
      maintenance: {
        sessions,
        due,
        brewsSince,
        medianDays: median(sessions.flatMap((s) => s.daysSincePrevious ?? [])),
        medianBrews: median(sessions.flatMap((s) => s.brewsSincePrevious ?? [])),
        lastFilterChange: events.dated.findLast((e) => e.code === CARE_FILTER)?.ts ?? null,
      },
      machines: perMachine(dated, undated, primary),
    };
  });

  const now = nowS();
  return {
    now,
    today: localParts(now).date,
    periods: periodStats(brews, now, gapDates(settled.gaps)),
    ...settled,
    maintenance: { ...maintenance, dueSince: dueSince(maintenance.due, careTimes, now) },
  };
}
