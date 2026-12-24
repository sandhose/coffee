import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { buildDays, type Day } from "@/lab/calendar/days";
import { totalsOf, type Totals } from "@/lib/totals";
import { live } from "@/queries/live";
import { allEvents, cachedUntilChange, primaryMachine } from "../db";

export interface CalendarData {
  days: Day[];
  /** All brews, those without a date included, which no day can show. */
  allTime: Totals;
}

const fetchCalendarDays = createServerFn({ method: "GET" }).handler(() =>
  cachedUntilChange(env.DB, "lab:calendar", async (today): Promise<CalendarData> => {
    const [{ dated, undated }, primary] = await Promise.all([allEvents(env.DB), primaryMachine(env.DB)]);
    return { days: buildDays(dated, today, primary), allTime: totalsOf([...dated, ...undated]) };
  }),
);

export function calendarDaysQuery() {
  return queryOptions({
    queryKey: ["lab", "calendar", "days"],
    queryFn: ({ signal }) => fetchCalendarDays({ signal }),
    ...live<CalendarData>(() => true),
  });
}
