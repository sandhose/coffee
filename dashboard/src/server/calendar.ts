import { buildDays } from "@/lib/days";
import { gapDates } from "@/lib/incomplete";
import { totalsOf } from "@/lib/totals";
import type { CalendarData } from "@/lib/types/calendar";
import { allEvents, cachedUntilChange, missingBrews, primaryMachine, productMedians } from "./db";

export function getCalendar(db: D1Database): Promise<CalendarData> {
  return cachedUntilChange(db, "calendar", async (today) => {
    const [{ dated, undated }, primary, medians, gaps] = await Promise.all([allEvents(db), primaryMachine(db), productMedians(db), missingBrews(db)]);
    return { days: buildDays(dated, today, primary, medians, gapDates(gaps)), allTime: totalsOf([...dated, ...undated], medians) };
  });
}
