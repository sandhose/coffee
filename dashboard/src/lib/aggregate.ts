import { SERIES, seriesOf, type MachineStatus, type SeriesKey } from "./products";
import { addDays, daysBetween, localParts, startOfWeek } from "./time";

/** A dated event reduced to what time bucketing needs. */
export interface CompactRow {
  ts: number;
  code: number;
  n: number;
}

/** Brews that finished after `after`, up to and including `upTo`. */
export function brewsBetween(brews: { ts: number; n: number }[], after: number, upTo: number): number {
  return brews.reduce((sum, b) => (b.ts > after && b.ts <= upTo ? sum + b.n : sum), 0);
}

export type SeriesCounts = Record<SeriesKey, number>;

export function emptySeries(): SeriesCounts {
  return Object.fromEntries(SERIES.map((s) => [s.key, 0])) as SeriesCounts;
}

export interface DailyBucket extends SeriesCounts {
  /** First Paris date of the bucket. */
  date: string;
  total: number;
}

/**
 * Brew counts per Paris day (or per Monday-started week) for [first, next),
 * split by product series, with empty buckets kept so the axis is continuous.
 */
export function bucketBrews(rows: CompactRow[], first: string, next: string, unit: "day" | "week"): DailyBucket[] {
  const start = unit === "week" ? startOfWeek(first) : first;
  const step = unit === "week" ? 7 : 1;
  const buckets: DailyBucket[] = [];
  const index = new Map<string, DailyBucket>();
  for (let d = start; d < next; d = addDays(d, step)) {
    const b = { date: d, total: 0, ...emptySeries() };
    buckets.push(b);
    index.set(d, b);
  }
  for (const r of rows) {
    const date = localParts(r.ts).date;
    const key = unit === "week" ? startOfWeek(date) : date;
    const b = index.get(key);
    if (!b) continue;
    b[seriesOf(r.code)] += r.n;
    b.total += r.n;
  }
  return buckets;
}

/** Brew counts by [weekday 0 = Monday][Paris hour]. */
export function weekdayHourGrid(rows: CompactRow[]): number[][] {
  const grid = Array.from({ length: 7 }, () => new Array<number>(24).fill(0));
  for (const r of rows) {
    const l = localParts(r.ts);
    grid[l.weekday]![l.hour]! += r.n;
  }
  return grid;
}

export function byHour(grid: number[][]): number[] {
  return Array.from({ length: 24 }, (_, h) => grid.reduce((sum, row) => sum + row[h]!, 0));
}

export function byWeekday(grid: number[][]): number[] {
  return grid.map((row) => row.reduce((a, b) => a + b, 0));
}

/** Brew counts by [day of the period][Paris hour], for the month density view. */
export function dayHourGrid(rows: CompactRow[], first: string, next: string): { dates: string[]; cells: number[][] } {
  const days = daysBetween(first, next);
  const dates = Array.from({ length: days }, (_, i) => addDays(first, i));
  const cells = dates.map(() => new Array<number>(24).fill(0));
  for (const r of rows) {
    const l = localParts(r.ts);
    const i = daysBetween(first, l.date);
    if (i >= 0 && i < days) cells[i]![l.hour]! += r.n;
  }
  return { dates, cells };
}

export interface StatusPoint {
  ts: number;
  status: MachineStatus;
}

export interface StatusSegment {
  from: number;
  to: number;
  status: MachineStatus;
}

/**
 * Contiguous status intervals clipped to [start, min(end, now)). `points` are
 * the transitions inside the window plus, if any, the last one before it.
 */
export function statusSegments(points: StatusPoint[], start: number, end: number, now: number): StatusSegment[] {
  const stop = Math.min(end, now);
  const sorted = [...points].sort((a, b) => a.ts - b.ts);
  const segments: StatusSegment[] = [];
  for (let i = 0; i < sorted.length; i++) {
    const p = sorted[i]!;
    const from = Math.max(p.ts, start);
    const to = Math.min(sorted[i + 1]?.ts ?? stop, stop);
    if (to <= from) continue;
    const last = segments[segments.length - 1];
    if (last && last.status === p.status && last.to === from) last.to = to;
    else segments.push({ from, to, status: p.status });
  }
  return segments;
}
