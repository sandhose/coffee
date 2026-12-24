import { byHour, byWeekday, weekdayHourGrid } from "@/lib/aggregate";
import { averageWeek, daysByWeekday, minuteOfWeek, overlayWeeks, quarterProfile } from "@/lib/averages";
import { FIRST_FULL_DATE, gapDates } from "@/lib/incomplete";
import { isCare } from "@/lib/products";
import { summarizeRecipes } from "@/lib/recipes";
import { addDays, daysBetween, localParts, midnightUtc, startOfWeek } from "@/lib/time";
import type { CompareMode, PatternMode, PatternsData } from "@/lib/types/patterns";
import { allEvents, cachedUntilChange, missingBrews, nowS } from "./db";

function weeksIn(firstMonday: string, nextMonday: string): number {
  return Math.round(daysBetween(firstMonday, nextMonday) / 7);
}

const latest = (a: string, b: string) => (a > b ? a : b);

export async function getPatterns(
  db: D1Database,
  mode: PatternMode,
  week: string,
  compare: CompareMode,
): Promise<PatternsData> {
  const { ref, ...rest } = await cachedUntilChange(db, `patterns:${mode}:${week}:${compare}`, async (today) => {
    const thisMonday = startOfWeek(today);

    let first = week;
    let next = addDays(week, 7);
    if (mode !== "week") {
      next = thisMonday;
      first = mode === "all" ? FIRST_FULL_DATE : latest(FIRST_FULL_DATE, addDays(thisMonday, mode === "4w" ? -28 : -84));
      if (first >= next) first = addDays(next, -7);
    }
    const weeks = weeksIn(first, next);

    let refPeriod: { label: string; first: string; next: string; weeks: number } | null = null;
    if (mode === "week" && compare !== "none") {
      const refNext = compare === "all" ? thisMonday : week;
      const refFirst = compare === "all" ? FIRST_FULL_DATE : latest(FIRST_FULL_DATE, addDays(week, -84));
      if (refFirst < refNext) {
        const refWeeks = weeksIn(refFirst, refNext);
        const before = refWeeks === 1 ? "The week before" : `Average of the ${refWeeks} weeks before`;
        refPeriod = {
          label: compare === "all" ? `Average of all ${refWeeks} complete weeks` : before,
          first: refFirst,
          next: refNext,
          weeks: refWeeks,
        };
      }
    }

    const [{ dated }, gaps] = await Promise.all([allEvents(db), missingBrews(db)]);
    const incomplete = gapDates(gaps);
    const brewsIn = (from: string, to: string) => {
      const [start, end] = [midnightUtc(from), midnightUtc(to)];
      return dated.filter((e) => !isCare(e.code) && e.ts >= start && e.ts < end);
    };
    /** Complete days only, with how many there are of each weekday. */
    const typical = (from: string, to: string) => ({
      brews: overlayWeeks(brewsIn(from, to).filter((e) => !incomplete.has(localParts(e.ts).date))),
      days: daysByWeekday(from, to, today, incomplete),
    });
    const rows = brewsIn(first, next);
    const average = mode === "week" ? null : typical(first, next);
    const averaged = average && averageWeek(average.brews, average.days);
    const grid = weekdayHourGrid(rows);
    const hour = byHour(grid);
    return {
      mode,
      compare,
      first,
      next,
      weeks,
      total: hour.reduce((a, b) => a + b, 0),
      grid,
      hour: averaged?.hour ?? hour,
      weekday: averaged?.weekday ?? byWeekday(grid),
      quarters: average && quarterProfile(average.brews, weeks, average.days.slice(0, 5).reduce((a, b) => a + b, 0)),
      ...summarizeRecipes(rows),
      ref: refPeriod && {
        label: refPeriod.label,
        weeks: refPeriod.weeks,
        ...typical(refPeriod.first, refPeriod.next),
      },
    };
  });

  const now = nowS();
  const elapsed = mode === "week" && now < midnightUtc(rest.next) ? minuteOfWeek(now) : null;
  return {
    ...rest,
    elapsed,
    reference: ref && {
      label: ref.label,
      weeks: ref.weeks,
      ...averageWeek(ref.brews, ref.days, elapsed ?? undefined),
    },
  };
}
