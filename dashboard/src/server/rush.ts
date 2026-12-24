import { gapDates, isCompleteDay } from "@/lib/incomplete";
import { FLAG_APPROX, isCare } from "@/lib/products";
import {
  DAY_FROM_H, DAY_TO_H, NOW_SLOT_S, RUSH_GAP_S, bestOf, countBrews, detectRuns, latestBrews, longestRun, slotProfile, smooth, streaks, type Brew,
} from "@/lib/rush";
import { addDays, isWorkday, localParts, midnightUtc, startOfWeek } from "@/lib/time";
import { totalsOf } from "@/lib/totals";
import type { Records, RushNow } from "@/lib/types/rush";
import { allEvents, cachedUntilChange, missingBrews, nowS, productMedians } from "./db";
import { litreRecords } from "./volume";

/** The dated brews, in time order. */
export function loadBrews(db: D1Database): Promise<Brew[]> {
  return cachedUntilChange(db, "rush:brews", async () => {
    const { dated } = await allEvents(db);
    return dated
      .filter((r) => !isCare(r.code))
      .map((r) => ({ ts: r.ts, code: r.code, n: r.n, durationS: r.duration_s, exact: r.exact === 1, approx: (r.flags & FLAG_APPROX) !== 0 }));
  });
}

const PROFILE_DAYS = 56;

/** Only the hours many people share leave the server: earlier brews would single out individuals. */
export function sharedHours(profile: number[]): number[] {
  const slotsPerHour = profile.length / 24;
  return profile.map((v, i) => (i >= DAY_FROM_H * slotsPerHour && i < DAY_TO_H * slotsPerHour ? v : 0));
}

export async function getRushNow(db: D1Database): Promise<RushNow> {
  const now = nowS();
  const data = await cachedUntilChange(db, "rush:now", async (today): Promise<Omit<RushNow, "now" | "latest">> => {
    const brews = await loadBrews(db);
    const incomplete = gapDates(await missingBrews(db));
    const workday = isWorkday(today);
    const dates: string[] = [];
    for (let d = addDays(today, -PROFILE_DAYS); d < today; d = addDays(d, 1)) {
      if (isCompleteDay(d, today, incomplete) && isWorkday(d) === workday) dates.push(d);
    }
    return { profile: sharedHours(smooth(slotProfile(brews, dates, NOW_SLOT_S))), workday, days: dates.length };
  });
  return { now, latest: latestBrews(await loadBrews(db), now), ...data };
}

export function getRecords(db: D1Database): Promise<Records> {
  return cachedUntilChange(db, "records", async (today) => {
    const [brews, { dated, undated }, medians, poured] = await Promise.all([loadBrews(db), allEvents(db), productMedians(db), litreRecords(db)]);
    const { days, hours, weeks } = countBrews(brews);
    const run = longestRun(detectRuns(brews));
    const dayStart = midnightUtc(today);
    const todays = brews.filter((b) => b.ts >= dayStart);
    return {
      today,
      day: bestOf(days),
      hour: bestOf(hours),
      week: bestOf(weeks),
      litres: { days: poured.days, weeks: poured.weeks, hours: poured.hours },
      run: run && {
        date: localParts(run.start).date,
        start: run.start,
        end: run.end,
        brews: run.brews,
        approx: run.rows.some((r) => r.approx),
      },
      streak: streaks(days, today),
      totals: totalsOf([...dated, ...undated], medians),
      current: {
        day: days.get(today) ?? 0,
        hour: bestOf(countBrews(todays).hours)?.n ?? 0,
        week: weeks.get(startOfWeek(today)) ?? 0,
        run: longestRun(detectRuns(todays, RUSH_GAP_S, 1))?.brews ?? 0,
      },
    };
  });
}
