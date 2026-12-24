import { bucketBrews } from "@/lib/aggregate";
import { rollingWorkdayAverage, workdayAverage } from "@/lib/averages";
import { gapsIn } from "@/lib/incomplete";
import { cupsOf, isCare } from "@/lib/products";
import { addDays, daysBetween, localParts, midnightUtc, startOfWeek } from "@/lib/time";
import type { DailyData, DailyRange } from "@/lib/types/daily";
import { allEvents, cachedUntilChange, firstBrewDate, missingBrews, primaryMachine } from "./db";

/** Weekly buckets past this many days keep the daily chart readable. */
const MAX_DAILY_BARS = 180;

/** Enough days before the range for its first workday to have five workdays to average. */
const TREND_LEAD_DAYS = 7;

export function getDaily(db: D1Database, range: DailyRange): Promise<DailyData> {
  return cachedUntilChange(db, `daily:${range}`, async (today) => {
    const [{ dated }, primary, gaps] = await Promise.all([allEvents(db), primaryMachine(db), missingBrews(db)]);
    const next = addDays(today, 1);
    const firstBrew = (await firstBrewDate(db)) ?? today;
    const requested = range === "all" ? firstBrew : addDays(today, -(Number(range) - 1));
    const first = requested < firstBrew ? firstBrew : requested;
    const unit = daysBetween(first, next) > MAX_DAILY_BARS ? "week" : "day";
    const lead = addDays(first, -TREND_LEAD_DAYS);
    const from = lead < firstBrew ? firstBrew : lead;

    const every = dated.filter((e) => !isCare(e.code));
    const loaner = primary === null ? [] : every.filter((e) => e.machine !== primary);
    const [start, end] = [midnightUtc(from), midnightUtc(next)];
    const brews = every.filter((e) => e.ts >= start && e.ts < end);

    const days = bucketBrews(brews, from, next, "day");
    const inRange = days.filter((d) => d.date >= first);
    const trend = unit === "day" ? rollingWorkdayAverage(days, today) : null;
    const buckets = unit === "day" ? inRange : bucketBrews(brews, first, next, "week");
    const cups = new Map<string, number>();
    for (const b of brews) {
      const { date } = localParts(b.ts);
      const key = unit === "week" ? startOfWeek(date) : date;
      cups.set(key, (cups.get(key) ?? 0) + b.n * cupsOf(b.code));
    }
    return {
      range,
      unit,
      first,
      today,
      buckets: buckets.map((b) => ({ ...b, cups: cups.get(b.date) ?? 0, trend: trend?.get(b.date) ?? null })),
      workdays: workdayAverage(inRange, today),
      gaps: gapsIn(gaps, buckets[0]?.date ?? first, next),
      loaner: loaner.length ? { first: localParts(loaner[0]!.ts).date, last: localParts(loaner.at(-1)!.ts).date } : null,
    };
  });
}
