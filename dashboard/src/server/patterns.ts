import { byHour, byWeekday, weekdayHourGrid, type CompactRow } from "@/lib/aggregate";
import { firstFullMonday, minuteOfWeek, overlayWeeks, quarterProfile, referenceAverage, round1 } from "@/lib/averages";
import { summarizeRecipes, type RecipeRow } from "@/lib/recipes";
import { addDays, daysBetween, midnightUtc, startOfWeek } from "@/lib/time";
import type { CompareMode, PatternMode, PatternsData } from "@/lib/types/patterns";
import { TS, cachedUntilChange, firstBrewDate, nowS } from "./db";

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
    const firstMonday = firstFullMonday((await firstBrewDate(db)) ?? thisMonday);

    let first = week;
    let next = addDays(week, 7);
    if (mode !== "week") {
      next = thisMonday;
      first = mode === "all" ? firstMonday : latest(firstMonday, addDays(thisMonday, mode === "4w" ? -28 : -84));
      if (first >= next) first = addDays(next, -7);
    }
    const weeks = weeksIn(first, next);

    let refPeriod: { label: string; first: string; next: string; weeks: number } | null = null;
    if (mode === "week" && compare !== "none") {
      const refNext = compare === "all" ? thisMonday : week;
      const refFirst = compare === "all" ? firstMonday : latest(firstMonday, addDays(week, -84));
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

    const brewsIn = `FROM (SELECT ${TS} AS ts, code, n, volume_ml, strength FROM events WHERE code < 128) WHERE ts >= ?1 AND ts < ?2`;
    const statements = [
      db.prepare(`SELECT ts, code, n ${brewsIn}`).bind(midnightUtc(first), midnightUtc(next)),
      db
        .prepare(`SELECT code, volume_ml, strength, SUM(n) AS n ${brewsIn} GROUP BY code, volume_ml, strength`)
        .bind(midnightUtc(first), midnightUtc(next)),
    ];
    if (refPeriod) {
      statements.push(
        db.prepare(`SELECT ts, code, n ${brewsIn}`).bind(midnightUtc(refPeriod.first), midnightUtc(refPeriod.next)),
      );
    }
    const [rowsRes, recipesRes, refRes] = await db.batch(statements);

    const rows = rowsRes!.results as unknown as CompactRow[];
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
      ...summarizeRecipes(recipesRes!.results as unknown as RecipeRow[]),
      ref: refPeriod && {
        label: refPeriod.label,
        weeks: refPeriod.weeks,
        brews: overlayWeeks(refRes!.results as unknown as CompactRow[]),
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
