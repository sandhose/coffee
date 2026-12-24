import { byHour, byWeekday, weekdayHourGrid, type CompactRow } from "@/lib/aggregate";
import { codeName } from "@/lib/products";
import { addDays, daysBetween, midnightUtc, startOfWeek } from "@/lib/time";
import type { CompareMode, PatternMode, PatternsData } from "@/lib/types/patterns";
import { TS, cachedUntilChange, firstBrewDate } from "./db";

function weeksIn(firstMonday: string, nextMonday: string): number {
  return Math.round(daysBetween(firstMonday, nextMonday) / 7);
}

export function getPatterns(
  db: D1Database,
  mode: PatternMode,
  week: string,
  compare: CompareMode,
): Promise<PatternsData> {
  return cachedUntilChange(db, `patterns:${mode}:${week}:${compare}`, async (today) => {
    const thisMonday = startOfWeek(today);
    const firstMonday = startOfWeek((await firstBrewDate(db)) ?? thisMonday);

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
