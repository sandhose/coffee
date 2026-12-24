import { CARE_CLEANING, CARE_DESCALING, CARE_FILTER, alertLabel, codeName, type MachineStatus } from "@/lib/products";
import { localParts, midnightUtc, startOfMonth, startOfWeek } from "@/lib/time";
import type { Overview } from "@/lib/types/overview";
import { EVENT_COLS, SIGNAL_TS, STATUS_LIST, TS, cachedUntilChange, nowS, primaryMachine, toItem, type EventRow } from "./db";

export async function getOverview(db: D1Database): Promise<Overview> {
  const overview = await cachedUntilChange(db, "overview", async (today): Promise<Omit<Overview, "now">> => {
    const dayStart = midnightUtc(today);
    const weekStart = midnightUtc(startOfWeek(today));
    const monthStart = midnightUtc(startOfMonth(today));
    const primary = await primaryMachine(db);

    const [counts, last, care, status, alerts, machines] = await db.batch([
      db
        .prepare(
          `SELECT COALESCE(SUM(CASE WHEN ts >= ?1 THEN n END), 0) AS today,
                  COALESCE(SUM(CASE WHEN ts >= ?2 THEN n END), 0) AS week,
                  COALESCE(SUM(CASE WHEN ts >= ?3 THEN n END), 0) AS month,
                  COALESCE(SUM(n), 0) AS total,
                  COALESCE(SUM(CASE WHEN ts IS NULL THEN n END), 0) AS undated
           FROM (SELECT ${TS} AS ts, n FROM events WHERE code < 128)`,
        )
        .bind(dayStart, weekStart, monthStart),
      db.prepare(
        `SELECT ${EVENT_COLS} FROM events WHERE code < 128 AND ${TS} IS NOT NULL ORDER BY ${TS} DESC LIMIT 1`,
      ),
      db
        .prepare(
          `SELECT c.code, c.last, c.count,
                  (SELECT COALESCE(SUM(e.n), 0) FROM events e
                   WHERE e.code < 128 AND COALESCE(e.at, CASE WHEN e.clock = 1 THEN e.t * 60 END) > c.last) AS since
           FROM (SELECT code, MAX(${TS}) AS last, COUNT(*) AS count FROM events
                 WHERE code IN (?1, ?2, ?3) GROUP BY code) c`,
        )
        .bind(CARE_CLEANING, CARE_DESCALING, CARE_FILTER),
      db.prepare(
        `SELECT status, ${SIGNAL_TS} AS ts FROM signals
         WHERE kind = 'status' AND status IN (${STATUS_LIST}) ORDER BY ts DESC LIMIT 1`,
      ),
      db.prepare(
        `SELECT bit FROM (SELECT bit, active, ROW_NUMBER() OVER (PARTITION BY bit ORDER BY ${SIGNAL_TS} DESC, seq DESC) AS rn
                          FROM signals WHERE kind = 'alert')
         WHERE rn = 1 AND active = 1 ORDER BY bit`,
      ),
      db.prepare(
        `SELECT machine, SUM(n) AS brews, MIN(ts) AS first, MAX(ts) AS last
         FROM (SELECT machine, n, ${TS} AS ts FROM events WHERE code < 128)
         GROUP BY machine ORDER BY brews DESC`,
      ),
    ]);

    const c = counts!.results[0] as { today: number; week: number; month: number; total: number; undated: number };
    const lastRow = (last!.results as unknown as EventRow[])[0];
    const careRows = care!.results as { code: number; last: number | null; count: number; since: number }[];
    const statusRow = (status!.results as { status: MachineStatus; ts: number }[])[0];
    const machineRows = machines!.results as { machine: number; brews: number; first: number | null; last: number | null }[];
    const firstDated = machineRows.reduce<number | null>(
      (min, m) => (m.first !== null && (min === null || m.first < min) ? m.first : min),
      null,
    );

    return {
      today,
      tiles: { today: c.today, week: c.week, month: c.month, all: c.total },
      undated: c.undated,
      lastBrew: lastRow ? toItem(lastRow, primary) : null,
      machine: statusRow
        ? {
            status: statusRow.status,
            since: statusRow.ts,
            alerts: (alerts!.results as { bit: number }[]).map((a) => alertLabel(a.bit)),
          }
        : null,
      maintenance: [CARE_CLEANING, CARE_DESCALING, CARE_FILTER].map((code) => {
        const r = careRows.find((x) => x.code === code);
        return {
          code,
          label: codeName(code),
          last: r?.last ?? null,
          count: r?.count ?? 0,
          brewsSince: r && r.last !== null ? r.since : null,
        };
      }),
      machines: machineRows.map((m) => ({ loaner: m.machine !== primary, brews: m.brews, first: m.first, last: m.last })),
      firstDate: firstDated === null ? null : localParts(firstDated).date,
    };
  });
  return { now: nowS(), ...overview };
}
