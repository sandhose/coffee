import { bucketBrews, type CompactRow } from "@/lib/aggregate";
import { addDays, daysBetween, midnightUtc, startOfWeek } from "@/lib/time";
import type { DailyData, DailyRange } from "@/lib/types/daily";
import { TS, cachedUntilChange, firstBrewDate } from "./db";

/** Weekly buckets past this many days keep the daily chart readable. */
const MAX_DAILY_BARS = 180;

export function getDaily(db: D1Database, range: DailyRange): Promise<DailyData> {
  return cachedUntilChange(db, `daily:${range}`, async (today) => {
    const next = addDays(today, 1);
    const first =
      range === "all" ? ((await firstBrewDate(db)) ?? addDays(today, -29)) : addDays(today, -(Number(range) - 1));
    const unit = daysBetween(first, next) > MAX_DAILY_BARS ? "week" : "day";
    const since = midnightUtc(unit === "week" ? startOfWeek(first) : first);
    const { results } = await db
      .prepare(`SELECT ts, code, n FROM (SELECT ${TS} AS ts, code, n FROM events WHERE code < 128) WHERE ts >= ?1`)
      .bind(since)
      .all<CompactRow>();
    return { range, unit, buckets: bucketBrews(results, first, next, unit) };
  });
}
