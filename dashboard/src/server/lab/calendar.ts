import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { buildDays, type Day, type DayEvent } from "@/lab/calendar/days";
import { live } from "@/queries/live";
import { TS, cachedUntilChange, primaryMachine } from "../db";

const fetchCalendarDays = createServerFn({ method: "GET" }).handler(() =>
  cachedUntilChange(env.DB, "lab:calendar", async (today): Promise<Day[]> => {
    const { results } = await env.DB.prepare(
      `SELECT ts, code, n, volume_ml, machine, total
       FROM (SELECT ${TS} AS ts, code, n, volume_ml, machine, total FROM events) WHERE ts IS NOT NULL`,
    ).all<DayEvent>();
    return buildDays(results, today, await primaryMachine(env.DB));
  }),
);

export function calendarDaysQuery() {
  return queryOptions({
    queryKey: ["lab", "calendar", "days"],
    queryFn: ({ signal }) => fetchCalendarDays({ signal }),
    ...live<Day[]>(() => true),
  });
}
