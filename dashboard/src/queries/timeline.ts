import { keepPreviousData, queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { resolveAnchor, validateSearch, type DashboardSearch } from "@/lib/search";
import { todayParis } from "@/lib/time";
import type { TimelineData } from "@/lib/types/timeline";
import { getTimeline } from "@/server/timeline";
import { live } from "./live";

type TimelineSearch = Pick<DashboardSearch, "zoom" | "date" | "page">;

const fetchTimeline = createServerFn({ method: "GET" })
  .validator((raw: TimelineSearch): TimelineSearch => validateSearch({ ...raw }))
  .handler(({ data }) => {
    const anchor = resolveAnchor(data.date, todayParis());
    return getTimeline(env.DB, data.zoom ?? "day", anchor, data.page ?? 1);
  });

export function timelineQuery({ zoom, date, page }: TimelineSearch) {
  return queryOptions({
    // A null date follows the current day.
    queryKey: ["timeline", { zoom: zoom ?? "day", date: date ?? null, page: page ?? 1 }],
    queryFn: ({ signal }) => fetchTimeline({ data: { zoom, date, page }, signal }),
    placeholderData: keepPreviousData,
    ...live<TimelineData>((data) => date === undefined || (data !== undefined && data.now < data.end)),
  });
}
