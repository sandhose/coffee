import { careSessions, dueEpisodes, dueSince, type CareRow, type ReminderEdge } from "@/lib/overview/care";
import { TWO_CUP_CODES } from "@/lib/overview/cups";
import { median, perWorkday, periodStats, windowStart, type TimedCount } from "@/lib/overview/periods";
import { CARE_CLEANING, CARE_DESCALING, CARE_FILTER, type MachineStatus } from "@/lib/products";
import { localParts, midnightUtc } from "@/lib/time";
import type { Overview } from "@/lib/types/overview";
import { EVENT_COLS, SIGNAL_TS, STATUS_LIST, TS, cachedUntilChange, nowS, primaryMachine, toItem, type EventRow } from "./db";

const DECALC_ALERT = 33;
const CLEANING_ALERT = 34;

export async function getOverview(db: D1Database): Promise<Overview> {
  const { brews, careTimes, maintenance, ...settled } = await cachedUntilChange(db, "overview", async (today) => {
    const primary = await primaryMachine(db);

    const [totals, recent, last, care, status, alerts, reminders, runs, machines] = await db.batch([
      db.prepare(
        `SELECT COALESCE(SUM(n), 0) AS brews,
                COALESCE(SUM(CASE WHEN code IN (${TWO_CUP_CODES.join(", ")}) THEN 2 * n ELSE n END), 0) AS cups,
                COALESCE(SUM(CASE WHEN ${TS} IS NULL THEN n END), 0) AS undated
         FROM events WHERE code < 128`,
      ),
      db
        .prepare(`SELECT ts, SUM(n) AS n FROM (SELECT ${TS} AS ts, n FROM events WHERE code < 128) WHERE ts >= ?1 GROUP BY ts`)
        .bind(midnightUtc(windowStart(today))),
      db.prepare(
        `SELECT ${EVENT_COLS} FROM events WHERE code < 128 AND ${TS} IS NOT NULL ORDER BY ${TS} DESC LIMIT 1`,
      ),
      db
        .prepare(
          `SELECT ts, code, brewsBefore
           FROM (SELECT ts, code, SUM(CASE WHEN code < 128 THEN n ELSE 0 END) OVER (ORDER BY ts) AS brewsBefore
                 FROM (SELECT ${TS} AS ts, code, n FROM events) WHERE ts IS NOT NULL)
           WHERE code IN (?1, ?2, ?3) ORDER BY ts`,
        )
        .bind(CARE_CLEANING, CARE_DESCALING, CARE_FILTER),
      db.prepare(
        `SELECT status, ${SIGNAL_TS} AS ts FROM signals
         WHERE kind = 'status' AND status IN (${STATUS_LIST}) ORDER BY ts DESC LIMIT 1`,
      ),
      // An alert that clears while the board is down never gets its falling
      // edge, so older runs say nothing about the present.
      db.prepare(
        `SELECT bit FROM (SELECT bit, active, MAX(seq) FROM signals
                          WHERE kind = 'alert' AND run = (SELECT run FROM signals ORDER BY received_ms DESC LIMIT 1)
                          GROUP BY bit)
         WHERE active = 1 ORDER BY bit`,
      ),
      db
        .prepare(
          `SELECT run, bit, active, ${SIGNAL_TS} AS ts FROM signals
           WHERE kind = 'alert' AND bit IN (?1, ?2) ORDER BY ts, received_ms, seq`,
        )
        .bind(DECALC_ALERT, CLEANING_ALERT),
      // Only runs that heard the machine's alerts can tell whether it asks for care.
      db.prepare(
        `SELECT run, MAX(${SIGNAL_TS}) AS end FROM signals
         WHERE run IN (SELECT run FROM signals WHERE kind = 'alert') GROUP BY run ORDER BY MAX(received_ms)`,
      ),
      db.prepare(
        `SELECT machine, SUM(n) AS brews, MIN(ts) AS first, MAX(ts) AS last
         FROM (SELECT machine, n, ${TS} AS ts FROM events WHERE code < 128)
         GROUP BY machine ORDER BY brews DESC`,
      ),
    ]);

    const t = totals!.results[0] as { brews: number; cups: number; undated: number };
    const lastRow = (last!.results as unknown as EventRow[])[0];
    const statusRow = (status!.results as { status: MachineStatus; ts: number }[])[0];
    const machineRows = machines!.results as { machine: number; brews: number; first: number | null; last: number | null }[];
    const firstDated = machineRows.reduce<number | null>(
      (min, m) => (m.first !== null && (min === null || m.first < min) ? m.first : min),
      null,
    );

    const brews = recent!.results as unknown as TimedCount[];
    const careRows = care!.results as unknown as CareRow[];
    const programmes = careRows.filter((r) => r.code !== CARE_FILTER);
    const careTimes = programmes.map((r) => r.ts);
    const sessions = careSessions(programmes);
    const runRows = runs!.results as { run: number; end: number }[];

    return {
      brews,
      careTimes,
      firstDate: firstDated === null ? null : localParts(firstDated).date,
      allTime: {
        brews: t.brews,
        cups: t.cups,
        perWorkday: perWorkday(brews, today),
      },
      undated: t.undated,
      lastBrew: lastRow ? toItem(lastRow, primary) : null,
      machine: statusRow
        ? { status: statusRow.status, since: statusRow.ts, alerts: (alerts!.results as { bit: number }[]).map((a) => a.bit) }
        : null,
      maintenance: {
        sessions,
        due: dueEpisodes(
          reminders!.results as unknown as ReminderEdge[],
          new Map(runRows.map((r) => [r.run, r.end])),
          runRows.at(-1)?.run ?? null,
          careTimes,
        ),
        brewsSince: t.brews - t.undated - (programmes.at(-1)?.brewsBefore ?? 0),
        medianDays: median(sessions.flatMap((s) => (s.days === null ? [] : [s.days]))),
        medianBrews: median(sessions.flatMap((s) => (s.brews === null ? [] : [s.brews]))),
        lastFilterChange: careRows.findLast((r) => r.code === CARE_FILTER)?.ts ?? null,
      },
      machines: machineRows.map((m) => ({ loaner: m.machine !== primary, brews: m.brews, first: m.first, last: m.last })),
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
