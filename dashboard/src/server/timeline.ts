import { statusSegments, type StatusPoint } from "@/lib/aggregate";
import { CARE_REPEAT_S, collapseCare } from "@/lib/care";
import { gapsIn } from "@/lib/incomplete";
import { CARE_CODE_BASE } from "@/lib/products";
import { periodOf, type Zoom } from "@/lib/time";
import type { TimelineData } from "@/lib/types/timeline";
import { EVENT_COLS, cachedUntilChange, missingBrews, nowS, primaryMachine, toItem, type EventRow } from "./db";
import { readStatusPoints, statusStatements } from "./status";

export async function getTimeline(db: D1Database, zoom: Zoom, anchor: string): Promise<TimelineData> {
  const p = periodOf(zoom, anchor);
  const { statusPoints, ...rest } = await cachedUntilChange(db, `timeline:${zoom}:${p.first}`, async () => {
    const primary = await primaryMachine(db);
    const [periodRes, ...statusRes] = await db.batch([
      // Care events of the day before tell whether the period opens on a repeat.
      db
        .prepare(
          `SELECT * FROM (SELECT ${EVENT_COLS} FROM events)
           WHERE ts < ?2 AND (ts >= ?1 OR (code >= ${CARE_CODE_BASE} AND ts >= ?1 - ${CARE_REPEAT_S}))
           ORDER BY ts, code`,
        )
        .bind(p.start, p.end),
      ...(zoom === "month" ? [] : statusStatements(db, p.start, p.end)),
    ]);
    const rows = collapseCare(periodRes!.results as unknown as EventRow[]).filter((r) => r.ts >= p.start);
    return {
      ...p,
      gaps: gapsIn(await missingBrews(db), p.first, p.next),
      events: rows.map((r) => toItem(r, primary)),
      statusPoints: readStatusPoints(statusRes) satisfies StatusPoint[],
    };
  });
  const now = nowS();
  return { ...rest, now, status: statusSegments(statusPoints, p.start, p.end, now) };
}
