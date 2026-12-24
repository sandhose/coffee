import { keepPreviousData, queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { validateSearch, type DashboardSearch } from "@/lib/search";
import { getDaily } from "@/server/daily";

type DailySearch = Pick<DashboardSearch, "range">;

const fetchDaily = createServerFn({ method: "GET" })
  .validator((raw: DailySearch): DailySearch => validateSearch({ ...raw }))
  .handler(({ data }) => getDaily(env.DB, data.range ?? "30"));

export function dailyQuery({ range }: DailySearch) {
  return queryOptions({
    queryKey: ["daily", { range: range ?? "30" }],
    queryFn: ({ signal }) => fetchDaily({ data: { range }, signal }),
    placeholderData: keepPreviousData,
  });
}
