// Read-only queries on the coffee-log D1 database. Every statement is a
// SELECT; time bucketing happens in the Worker (see lib/time.ts).

import { bucketBrews, byHour, byWeekday, dayHourGrid, statusSegments, weekdayHourGrid, type CompactRow, type StatusPoint } from "@/lib/aggregate";
import {
  CARE_CLEANING,
  CARE_DESCALING,
  CARE_FILTER,
  FLAG_APPROX,
  MACHINE_STATUSES,
  alertLabel,
  codeName,
  isCare,
  type MachineStatus,
} from "@/lib/products";
import { addDays, daysBetween, localParts, midnightUtc, periodOf, startOfMonth, startOfWeek, type Zoom } from "@/lib/time";
import type {
  CompareMode,
  DailyData,
  DailyRange,
  EventItem,
  Overview,
  PatternMode,
  PatternsData,
  TimelineData,
} from "@/lib/types";

// How the read endpoints date an event: the board's `at`, else the unix
// minute when the stamp is wall-clock, else undated (NULL). Queries repeat
// this exact expression so one expression index on it would serve them all.
const TS = "COALESCE(at, CASE WHEN clock = 1 THEN t * 60 END)";
const SIGNAL_TS = "COALESCE(at, received_ms / 1000)";
const STATUS_LIST = MACHINE_STATUSES.map((s) => `'${s}'`).join(", ");

export const TABLE_PAGE_SIZE = 20;

interface EventRow {
  ts: number;
  exact: number | null;
  code: number;
  n: number;
  flags: number;
  volume_ml: number | null;
  strength: number | null;
  duration_s: number | null;
  machine: number;
}

const EVENT_COLS = `${TS} AS ts, exact, code, n, flags, volume_ml, strength, duration_s, machine`;

function toItem(r: EventRow, primary: number | null): EventItem {
  return {
    ts: r.ts,
    exact: r.exact === 1,
    code: r.code,
    name: codeName(r.code),
    care: isCare(r.code),
    n: r.n,
    approx: (r.flags & FLAG_APPROX) !== 0,
    volumeMl: r.volume_ml,
    strengthBeans: r.strength === null ? null : r.strength / 2,
    durationS: r.duration_s,
    loaner: primary !== null && r.machine !== primary,
  };
}

const cache = new Map<string, { expires: number; value: Promise<unknown> }>();

/** Memoizes a query result in the isolate so repeated page loads share it. */
function cached<T>(key: string, ttlMs: number, load: () => Promise<T>): Promise<T> {
  const now = Date.now();
  const hit = cache.get(key);
  if (hit && hit.expires > now) return hit.value as Promise<T>;
  if (cache.size > 200) {
    for (const [k, v] of cache) if (v.expires <= now) cache.delete(k);
  }
  const value = load();
  cache.set(key, { expires: now + ttlMs, value });
  value.catch(() => cache.delete(key));
  return value;
}

const TTL = 60_000;

/** The machine with the most brews; others are loaners. */
function primaryMachine(db: D1Database): Promise<number | null> {
  return cached("primary", 10 * TTL, async () => {
    const row = await db
      .prepare(`SELECT machine FROM events WHERE code < 128 GROUP BY machine ORDER BY SUM(n) DESC LIMIT 1`)
      .first<{ machine: number }>();
    return row?.machine ?? null;
  });
}

function nowS(): number {
  return Math.floor(Date.now() / 1000);
}

export function getOverview(db: D1Database): Promise<Overview> {
  return cached("overview", TTL, async () => {
    const now = nowS();
    const today = localParts(now).date;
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
      now,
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
}

/** Weekly buckets past this many days keep the daily chart readable. */
const MAX_DAILY_BARS = 180;

export function getDaily(db: D1Database, range: DailyRange, firstDate: string | null): Promise<DailyData> {
  return cached(`daily:${range}`, TTL, async () => {
    const today = localParts(nowS()).date;
    const next = addDays(today, 1);
    const first =
      range === "all" ? (firstDate ?? addDays(today, -29)) : addDays(today, -(Number(range) - 1));
    const unit = daysBetween(first, next) > MAX_DAILY_BARS ? "week" : "day";
    const since = midnightUtc(unit === "week" ? startOfWeek(first) : first);
    const { results } = await db
      .prepare(`SELECT ts, code, n FROM (SELECT ${TS} AS ts, code, n FROM events WHERE code < 128) WHERE ts >= ?1`)
      .bind(since)
      .all<CompactRow>();
    return { range, unit, buckets: bucketBrews(results, first, next, unit) };
  });
}

export function getTimeline(db: D1Database, zoom: Zoom, anchor: string, page: number): Promise<TimelineData> {
  return cached(`timeline:${zoom}:${anchor}:${page}`, TTL, async () => {
    const now = nowS();
    const p = periodOf(zoom, anchor);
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
    const status = statusRes ? statusSegments(statusRes.results as unknown as StatusPoint[], p.start, p.end, now) : [];

    return {
      zoom,
      anchor,
      first: p.first,
      next: p.next,
      start: p.start,
      end: p.end,
      now,
      events,
      status,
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
}

function weeksIn(firstMonday: string, nextMonday: string): number {
  return Math.round(daysBetween(firstMonday, nextMonday) / 7);
}

export function getPatterns(
  db: D1Database,
  mode: PatternMode,
  week: string,
  compare: CompareMode,
  firstDate: string | null,
): Promise<PatternsData> {
  return cached(`patterns:${mode}:${week}:${compare}`, TTL, async () => {
    const thisMonday = startOfWeek(localParts(nowS()).date);
    const firstMonday = startOfWeek(firstDate ?? thisMonday);

    let first: string;
    let next: string;
    if (mode === "week") {
      first = week;
      next = addDays(week, 7);
    } else {
      next = thisMonday;
      first = mode === "all" ? firstMonday : addDays(thisMonday, -7 * (mode === "4w" ? 4 : 12));
      if (first < firstMonday) first = firstMonday;
      if (first >= next) first = addDays(next, -7);
    }
    const weeks = mode === "week" ? 1 : weeksIn(first, next);

    let ref: { label: string; first: string; next: string } | null = null;
    if (mode === "week" && compare !== "none") {
      const refNext = compare === "all" ? thisMonday : week;
      let refFirst = compare === "all" ? firstMonday : addDays(week, -84);
      if (refFirst < firstMonday) refFirst = firstMonday;
      if (refFirst < refNext) {
        ref = {
          label: compare === "all" ? "All-time weekly average" : "Average of the 12 weeks before",
          first: refFirst,
          next: refNext,
        };
      }
    }

    const start = midnightUtc(first);
    const end = midnightUtc(next);
    const brewsIn = `FROM (SELECT ${TS} AS ts, code, n, volume_ml, strength FROM events WHERE code < 128) WHERE ts >= ?1 AND ts < ?2`;
    const statements = [
      db.prepare(`SELECT ts, code, n ${brewsIn}`).bind(start, end),
      db.prepare(`SELECT code, SUM(n) AS n ${brewsIn} GROUP BY code ORDER BY n DESC`).bind(start, end),
      db
        .prepare(`SELECT MIN(volume_ml / 20, 15) AS bin, COUNT(*) AS n ${brewsIn} AND volume_ml IS NOT NULL GROUP BY bin ORDER BY bin`)
        .bind(start, end),
      db
        .prepare(`SELECT strength, COUNT(*) AS n ${brewsIn} AND strength IS NOT NULL GROUP BY strength ORDER BY strength`)
        .bind(start, end),
    ];
    if (ref) {
      statements.push(db.prepare(`SELECT ts, code, n ${brewsIn}`).bind(midnightUtc(ref.first), midnightUtc(ref.next)));
    }
    const [rowsRes, mixRes, volRes, strRes, refRes] = await db.batch(statements);

    const grid = weekdayHourGrid(rowsRes!.results as unknown as CompactRow[]);
    const perWeek = (xs: number[], w: number) => xs.map((x) => Math.round((x / w) * 10) / 10);
    const hour = byHour(grid);
    const weekday = byWeekday(grid);

    let reference: PatternsData["reference"] = null;
    if (ref && refRes) {
      const refGrid = weekdayHourGrid(refRes.results as unknown as CompactRow[]);
      const refWeeks = Math.max(1, weeksIn(ref.first, ref.next));
      reference = {
        label: ref.label,
        weeks: refWeeks,
        hour: perWeek(byHour(refGrid), refWeeks),
        weekday: perWeek(byWeekday(refGrid), refWeeks),
      };
    }

    const volume = volRes!.results as { bin: number; n: number }[];
    const strength = (strRes!.results as { strength: number; n: number }[]).map((s) => ({ beans: s.strength / 2, n: s.n }));
    return {
      mode,
      compare,
      first,
      next,
      weeks,
      total: hour.reduce((a, b) => a + b, 0),
      grid,
      hour: mode === "week" ? hour : perWeek(hour, weeks),
      weekday: mode === "week" ? weekday : perWeek(weekday, weeks),
      reference,
      mix: (mixRes!.results as { code: number; n: number }[]).map((m) => ({ code: m.code, name: codeName(m.code), n: m.n })),
      volume,
      strength,
      volumeKnown: volume.reduce((a, b) => a + b.n, 0),
      strengthKnown: strength.reduce((a, b) => a + b.n, 0),
    };
  });
}
