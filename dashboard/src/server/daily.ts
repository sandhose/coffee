import { bucketBrews, type CompactRow } from "@/lib/aggregate";
import { rollingWorkdayAverage, workdayAverage } from "@/lib/averages";
import { cupsPerBrew } from "@/lib/cups";
import { addDays, daysBetween, localParts, midnightUtc, startOfWeek } from "@/lib/time";
import type { DailyData, DailyRange } from "@/lib/types/daily";
import { TS, cachedUntilChange, firstBrewDate, primaryMachine } from "./db";

/** Weekly buckets past this many days keep the daily chart readable. */
const MAX_DAILY_BARS = 180;

/** Enough days before the range for its first workday to have five workdays to average. */
const TREND_LEAD_DAYS = 7;

export function getDaily(db: D1Database, range: DailyRange): Promise<DailyData> {
  return cachedUntilChange(db, `daily:${range}`, async (today) => {
    const next = addDays(today, 1);
    const firstBrew = (await firstBrewDate(db)) ?? today;
    const requested = range === "all" ? firstBrew : addDays(today, -(Number(range) - 1));
    const first = requested < firstBrew ? firstBrew : requested;
    const unit = daysBetween(first, next) > MAX_DAILY_BARS ? "week" : "day";
    const lead = addDays(first, -TREND_LEAD_DAYS);
    const from = lead < firstBrew ? firstBrew : lead;
    const primary = await primaryMachine(db);

    const [rowsRes, loanerRes] = await db.batch([
      db
        .prepare(`SELECT ts, code, n FROM (SELECT ${TS} AS ts, code, n FROM events WHERE code < 128) WHERE ts >= ?1 AND ts < ?2`)
        .bind(midnightUtc(from), midnightUtc(next)),
      db
        .prepare(`SELECT MIN(${TS}) AS first, MAX(${TS}) AS last FROM events WHERE code < 128 AND machine <> ?1`)
        .bind(primary ?? 0),
    ]);
    const rows = rowsRes!.results as unknown as CompactRow[];
    const loaner = loanerRes!.results[0] as { first: number | null; last: number | null } | undefined;

    const days = bucketBrews(rows, from, next, "day");
    const inRange = days.filter((d) => d.date >= first);
    const trend = unit === "day" ? rollingWorkdayAverage(days, today) : null;
    const buckets = unit === "day" ? inRange : bucketBrews(rows, first, next, "week");
    const cups = new Map<string, number>();
    for (const r of rows) {
      const date = localParts(r.ts).date;
      const key = unit === "week" ? startOfWeek(date) : date;
      cups.set(key, (cups.get(key) ?? 0) + r.n * cupsPerBrew(r.code));
    }
    return {
      range,
      unit,
      first,
      today,
      buckets: buckets.map((b) => ({ ...b, cups: cups.get(b.date) ?? 0, trend: trend?.get(b.date) ?? null })),
      workdays: workdayAverage(inRange, today),
      loaner:
        loaner?.first != null && loaner.last != null
          ? { first: localParts(loaner.first).date, last: localParts(loaner.last).date }
          : null,
    };
  });
}
