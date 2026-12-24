// The board reports `away` whether the machine switched itself off or its
// radio dropped out. This tells the two apart from what happened just before.

import type { StatusPoint } from "@/lib/aggregate";
import type { MachineStatus } from "@/lib/products";
import { SIGNAL_TS, STATUS_LIST, TS } from "./db";

/** Alert bit the machine raises while it shuts down (and at other busy moments). */
const PLEASE_WAIT_BIT = 17;
/** Longest delay between that alert and the board losing the machine. */
const SHUTDOWN_S = 15;
/** The machine switches off after an hour idle; stamps may be a few minutes early or late. */
const IDLE_S = 55 * 60;

function anyWithin(sorted: number[], from: number, to: number): boolean {
  let lo = 0;
  let hi = sorted.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (sorted[mid]! < from) lo = mid + 1;
    else hi = mid;
  }
  return lo < sorted.length && sorted[lo]! <= to;
}

/**
 * Turns `away` into `off` when the machine was shutting down or had been idle
 * for as long as its auto-off delay. `waits` are the times of please_wait
 * rises and `uses` those of brews and care programmes, both ascending and
 * reaching back at least an hour before the first point.
 */
export function classifyAway(points: StatusPoint[], waits: number[], uses: number[]): StatusPoint[] {
  return points.map((p) => {
    if (p.status !== "away") return p;
    const shutdown = anyWithin(waits, p.ts - SHUTDOWN_S, p.ts);
    const idle = !anyWithin(uses, p.ts - IDLE_S, p.ts);
    return shutdown || idle ? { ts: p.ts, status: "off" } : p;
  });
}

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
        `SELECT ts FROM (SELECT ${SIGNAL_TS} AS ts FROM signals WHERE kind = 'alert' AND bit = ${PLEASE_WAIT_BIT} AND active = 1)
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
