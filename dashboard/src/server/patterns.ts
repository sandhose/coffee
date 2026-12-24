import { byHour, byWeekday, weekdayHourGrid } from "@/lib/aggregate";
import { minuteOfWeek, overlayWeeks, quarterProfile, referenceAverage, round1 } from "@/lib/averages";
import { FIRST_FULL_DATE } from "@/lib/incomplete";
import { isCare } from "@/lib/products";
import { summarizeRecipes } from "@/lib/recipes";
import { addDays, daysBetween, midnightUtc, startOfWeek } from "@/lib/time";
import type { CompareMode, PatternMode, PatternsData } from "@/lib/types/patterns";
import { allEvents, cachedUntilChange, nowS } from "./db";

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

    const { dated } = await allEvents(db);
    const brewsIn = (from: string, to: string) => {
      const [start, end] = [midnightUtc(from), midnightUtc(to)];
      return dated.filter((e) => !isCare(e.code) && e.ts >= start && e.ts < end);
    };
    const rows = brewsIn(first, next);
    const grid = weekdayHourGrid(rows);
    const hour = byHour(grid);
    const perWeek = (xs: number[]) => (mode === "week" ? xs : xs.map((x) => round1(x / weeks)));
    return {
      mode,
      compare,
      first,
      next,
      weeks,
      total: hour.reduce((a, b) => a + b, 0),
      grid,
      hour: perWeek(hour),
      weekday: perWeek(byWeekday(grid)),
      quarters: quarterProfile(overlayWeeks(rows), weeks),
      ...summarizeRecipes(rows),
      ref: refPeriod && {
        label: refPeriod.label,
        weeks: refPeriod.weeks,
        brews: overlayWeeks(brewsIn(refPeriod.first, refPeriod.next)),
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
      ...referenceAverage(ref.brews, ref.weeks, elapsed ?? undefined),
    },
  };
}
