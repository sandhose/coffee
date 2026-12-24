import { bucketBrews } from "@/lib/aggregate";
import { rollingMean } from "@/lib/averages";
import { FIRST_FULL_DATE, completeWorkdays, gapDates, gapsIn, workdayMean } from "@/lib/incomplete";
import { brewsByDate } from "@/lib/periods";
import { isCare } from "@/lib/products";
import { rinsesByDate, rinsesOver } from "@/lib/snapshots";
import { addDays, daysBetween, localParts, midnightUtc } from "@/lib/time";
import type { DailyData, DailyRange } from "@/lib/types/daily";
import { asMeasure, type Measure } from "@/lib/volume";
import { allEvents, cachedUntilChange, countedByMachine, firstBrewDate, missingBrews, primaryMachine, productMedians, type EventRow } from "./db";

/** Weekly buckets past this many days keep the daily chart readable. */
const MAX_DAILY_BARS = 180;

export function getDaily(db: D1Database, range: DailyRange, measure: Measure): Promise<DailyData> {
  return cachedUntilChange(db, `daily:${range}:${measure}`, async (today) => {
    const [{ dated }, primary, gaps, medians, spans] = await Promise.all([allEvents(db), primaryMachine(db), missingBrews(db), productMedians(db), countedByMachine(db)]);
    const next = addDays(today, 1);
    const firstBrew = (await firstBrewDate(db)) ?? today;
    const requested = range === "all" ? firstBrew : addDays(today, -(Number(range) - 1));
    const first = requested < firstBrew ? firstBrew : requested;
    const unit = daysBetween(first, next) > MAX_DAILY_BARS ? "week" : "day";

    const every = dated.filter((e) => !isCare(e.code));
    const loaner = primary === null ? [] : every.filter((e) => e.machine !== primary);
    const [start, end] = [midnightUtc(first), midnightUtc(next)];
    const brews = every.filter((e) => e.ts >= start && e.ts < end);

    const byDate = brewsByDate(asMeasure(every, measure, medians));
    const amountOn = (date: string) => byDate.get(date) ?? 0;
    const incomplete = gapDates(gaps);
    const trend = unit === "day" ? rollingMean(completeWorkdays(FIRST_FULL_DATE, today, incomplete), amountOn) : null;
    const isEstimate = (e: EventRow) => measure === "ml" && e.volume_ml === null;
    const bucket = (rows: EventRow[], as: Measure) => bucketBrews(asMeasure(rows, as, medians), first, next, unit);
    const buckets = bucket(brews.filter((e) => !isEstimate(e)), measure);
    const estimates = bucket(brews.filter(isEstimate), measure);
    const counts = bucket(brews, "brews");
    const cups = bucket(brews, "cups");
    const rinses = rinsesByDate(spans);
    return {
      range,
      measure,
      unit,
      first,
      today,
      buckets: buckets.map((b, i) => ({
        ...b,
        total: b.total + estimates[i]!.total,
        estimated: estimates[i]!.total,
        brews: counts[i]!.total,
        cups: cups[i]!.total,
        trend: trend?.get(b.date) ?? null,
        rinses: rinsesOver(rinses, b.date, unit === "week" ? 7 : 1),
      })),
      workdays: workdayMean(first, today, incomplete, amountOn),
      gaps: gapsIn(gaps, buckets[0]?.date ?? first, next),
      loaner: loaner.length ? { first: localParts(loaner[0]!.ts).date, last: localParts(loaner.at(-1)!.ts).date } : null,
    };
  });
}
