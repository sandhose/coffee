import type { StatusPoint } from "@/lib/aggregate";
import { IDLE_S, classifyAway } from "@/lib/machine/away";
import { ALERT_BIT, type MachineStatus } from "@/lib/products";
import { SIGNAL_TS, STATUS_LIST, TS } from "./db";

const STATUS_POINTS = `SELECT status, ${SIGNAL_TS} AS ts, run, seq FROM signals WHERE kind = 'status' AND status IN (${STATUS_LIST})`;

/**
 * Statements reading the status changes in [start, end) and the last one
 * before `start`. Pass their results, in order, to `readStatusPoints`.
 */
export function statusStatements(db: D1Database, start: number, end: number): D1PreparedStatement[] {
  const since = `(SELECT COALESCE(MAX(ts), ?1) FROM (${STATUS_POINTS}) WHERE ts < ?1) - ${IDLE_S}`;
  return [
    db
      .prepare(
        `SELECT status, ts FROM (
           SELECT * FROM (${STATUS_POINTS}) WHERE ts >= ?1 AND ts < ?2
           UNION ALL
           SELECT * FROM (SELECT * FROM (${STATUS_POINTS}) WHERE ts < ?1 ORDER BY ts DESC, run, seq DESC LIMIT 1)
         ) ORDER BY ts, run, seq`,
      )
      .bind(start, end),
    db
      .prepare(
        `SELECT ts FROM (SELECT ${SIGNAL_TS} AS ts FROM signals WHERE kind = 'alert' AND bit = ${ALERT_BIT.pleaseWait} AND active = 1)
         WHERE ts >= ${since} AND ts < ?2 ORDER BY ts`,
      )
      .bind(start, end),
    db.prepare(`SELECT ts FROM (SELECT ${TS} AS ts FROM events) WHERE ts >= ${since} AND ts < ?2 ORDER BY ts`).bind(start, end),
  ];
}

/** The status changes in time order, with `away` and `off` told apart. */
export function readStatusPoints(results: { results: unknown[] }[]): StatusPoint[] {
  const [points, waits, uses] = results;
  const times = (r: { results: unknown[] } | undefined) => ((r?.results ?? []) as { ts: number }[]).map((x) => x.ts);
  return classifyAway((points?.results ?? []) as { ts: number; status: MachineStatus }[], times(waits), times(uses));
}
