import { USUAL_WEEKS, gapDates } from "@/lib/incomplete";
import { toDays, type PaceData } from "@/lib/pace";
import { isCare } from "@/lib/products";
import { addDays, localParts, midnightUtc, startOfWeek } from "@/lib/time";
import { allEvents, cachedUntilChange, missingBrews, nowS } from "./db";

/** The days of a week and of the weeks they are compared with; `week` is its Monday, by default the current one. */
export async function getPace(db: D1Database, week: string | undefined): Promise<PaceData> {
  const settled = await cachedUntilChange(db, `pace:${week ?? "current"}`, async (today): Promise<Omit<PaceData, "now">> => {
    const thisWeek = startOfWeek(today);
    const monday = week && week < thisWeek ? week : thisWeek;
    const first = addDays(monday, -7 * USUAL_WEEKS);
    const next = monday === thisWeek ? addDays(today, 1) : addDays(monday, 7);
    const [start, end] = [midnightUtc(first), midnightUtc(next)];
    const brews = (await allEvents(db)).dated.filter((e) => !isCare(e.code) && e.ts >= start && e.ts < end);
    const rows = brews.map((r) => {
      const l = localParts(r.ts);
      return { date: l.date, minute: l.hour * 60 + l.minute, n: r.n };
    });
    return { today, days: toDays(rows, first, next, gapDates(await missingBrews(db))) };
  });
  return { now: nowS(), ...settled };
}
