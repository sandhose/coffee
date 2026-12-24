import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import type { CalendarData } from "@/lib/types/calendar";
import { getCalendar } from "@/server/calendar";
import { live } from "./live";

const fetchCalendar = createServerFn({ method: "GET" }).handler(() => getCalendar(env.DB));

export function calendarQuery() {
  return queryOptions({
    queryKey: ["calendar"],
    queryFn: ({ signal }) => fetchCalendar({ signal }),
    ...live<CalendarData>(() => true),
  });
}
