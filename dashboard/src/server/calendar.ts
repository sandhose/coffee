import { buildDays } from "@/lib/days";
import { totalsOf } from "@/lib/totals";
import type { CalendarData } from "@/lib/types/calendar";
import { allEvents, cachedUntilChange, primaryMachine } from "./db";

export function getCalendar(db: D1Database): Promise<CalendarData> {
  return cachedUntilChange(db, "calendar", async (today) => {
    const [{ dated, undated }, primary] = await Promise.all([allEvents(db), primaryMachine(db)]);
    return { days: buildDays(dated, today, primary), allTime: totalsOf([...dated, ...undated]) };
  });
}
