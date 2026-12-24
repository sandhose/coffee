import { dayHourGrid, statusSegments, type CompactRow, type StatusPoint } from "@/lib/aggregate";
import { codeName, isCare } from "@/lib/products";
import { localParts, periodOf, type Zoom } from "@/lib/time";
import type { EventItem } from "@/lib/types/event";
import type { TimelineData } from "@/lib/types/timeline";
import { EVENT_COLS, SIGNAL_TS, STATUS_LIST, cachedUntilChange, nowS, primaryMachine, toItem, type EventRow } from "./db";

const TABLE_PAGE_SIZE = 20;

export async function getTimeline(db: D1Database, zoom: Zoom, anchor: string, page: number): Promise<TimelineData> {
  const p = periodOf(zoom, anchor);
  const { statusPoints, ...rest } = await cachedUntilChange(db, `timeline:${zoom}:${anchor}:${page}`, async () => {
    const primary = await primaryMachine(db);
    const inPeriod = `FROM (SELECT ${EVENT_COLS} FROM events) WHERE ts >= ?1 AND ts < ?2`;
    const offset = (page - 1) * TABLE_PAGE_SIZE;

    const statements = [
      db.prepare(`SELECT COUNT(*) AS total, COALESCE(SUM(CASE WHEN code < 128 THEN n END), 0) AS brews ${inPeriod}`).bind(p.start, p.end),
      db
        .prepare(`SELECT * ${inPeriod} ORDER BY ts DESC, code LIMIT ?3 OFFSET ?4`)
        .bind(p.start, p.end, TABLE_PAGE_SIZE, offset),
      zoom === "month"
        ? db.prepare(`SELECT ts, code, n ${inPeriod}`).bind(p.start, p.end)
        : db.prepare(`SELECT * ${inPeriod} ORDER BY ts`).bind(p.start, p.end),
    ];
    if (zoom !== "month") {
      statements.push(
        db
          .prepare(
            `SELECT status, ts FROM (SELECT status, ${SIGNAL_TS} AS ts FROM signals
                                     WHERE kind = 'status' AND status IN (${STATUS_LIST}))
             WHERE ts >= ?1 AND ts < ?2
             UNION ALL
             SELECT * FROM (SELECT status, ${SIGNAL_TS} AS ts FROM signals
                            WHERE kind = 'status' AND status IN (${STATUS_LIST}) AND ${SIGNAL_TS} < ?1
                            ORDER BY ts DESC LIMIT 1)`,
          )
          .bind(p.start, p.end),
      );
    }
    const [countRes, pageRes, periodRes, statusRes] = await db.batch(statements);
    const counts = countRes!.results[0] as { total: number; brews: number };

    let events: EventItem[] = [];
    let density: TimelineData["density"] = null;
    if (zoom === "month") {
      const rows = periodRes!.results as unknown as CompactRow[];
      const brews = rows.filter((r) => !isCare(r.code));
      density = {
        ...dayHourGrid(brews, p.first, p.next),
        care: rows.filter((r) => isCare(r.code)).map((r) => ({ date: localParts(r.ts).date, name: codeName(r.code) })),
      };
    } else {
      events = (periodRes!.results as unknown as EventRow[]).map((r) => toItem(r, primary));
    }

    return {
      zoom,
      anchor,
      first: p.first,
      next: p.next,
      start: p.start,
      end: p.end,
      events,
      statusPoints: (statusRes?.results ?? []) as unknown as StatusPoint[],
      density,
      brews: counts.brews,
      table: {
        rows: (pageRes!.results as unknown as EventRow[]).map((r) => toItem(r, primary)),
        total: counts.total,
        page,
        pageSize: TABLE_PAGE_SIZE,
        pages: Math.max(1, Math.ceil(counts.total / TABLE_PAGE_SIZE)),
      },
    };
  });
  const now = nowS();
  return { ...rest, now, status: statusSegments(statusPoints, p.start, p.end, now) };
}
