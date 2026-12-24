import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { buildDays, type Day } from "@/lab/calendar/days";
import { live } from "@/queries/live";
import { allEvents, cachedUntilChange, primaryMachine } from "../db";

const fetchCalendarDays = createServerFn({ method: "GET" }).handler(() =>
  cachedUntilChange(env.DB, "lab:calendar", async (today): Promise<Day[]> => {
    const [{ dated }, primary] = await Promise.all([allEvents(env.DB), primaryMachine(env.DB)]);
    return buildDays(dated, today, primary);
  }),
);

export function calendarDaysQuery() {
  return queryOptions({
    queryKey: ["lab", "calendar", "days"],
    queryFn: ({ signal }) => fetchCalendarDays({ signal }),
    ...live<Day[]>(() => true),
  });
}
