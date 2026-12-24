import { keepPreviousData, queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { unpackResult, type Packed } from "@/lib/event-columns";
import { resolveAnchor, validateSearch, type DashboardSearch } from "@/lib/search";
import { todayParis } from "@/lib/time";
import type { TimelineData } from "@/lib/types/timeline";
import { getTimeline } from "@/server/timeline";
import { live } from "./live";

type TimelineSearch = Pick<DashboardSearch, "zoom" | "date">;

const fetchTimeline = createServerFn({ method: "GET" })
  .validator((raw: TimelineSearch): TimelineSearch => validateSearch({ ...raw }))
  .handler(({ data }) => {
    const anchor = resolveAnchor(data.date, todayParis());
    return getTimeline(env.DB, data.zoom ?? "day", anchor);
  });

export function timelineQuery({ zoom, date }: TimelineSearch) {
  return queryOptions({
    // A null date follows the current day.
    queryKey: ["timeline", { zoom: zoom ?? "day", date: date ?? null }],
    queryFn: ({ signal }) => fetchTimeline({ data: { zoom, date }, signal }),
    placeholderData: keepPreviousData,
    select: unpackResult<TimelineData>,
    ...live<Packed<TimelineData>>((data) => date === undefined || (data !== undefined && data.now < data.end)),
  });
}
