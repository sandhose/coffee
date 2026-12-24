import { keepPreviousData, queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { validateSearch, type DashboardSearch } from "@/lib/search";
import type { DailyData } from "@/lib/types/daily";
import { getDaily } from "@/server/daily";
import { live } from "./live";

type DailySearch = Pick<DashboardSearch, "range" | "measure">;

const fetchDaily = createServerFn({ method: "GET" })
  .validator((raw: DailySearch): DailySearch => validateSearch({ ...raw }))
  .handler(({ data }) => getDaily(env.DB, data.range ?? "30", data.measure ?? "brews"));

export function dailyQuery({ range, measure }: DailySearch) {
  return queryOptions({
    queryKey: ["daily", { range: range ?? "30", measure: measure ?? "brews" }],
    queryFn: ({ signal }) => fetchDaily({ data: { range, measure }, signal }),
    placeholderData: keepPreviousData,
    ...live<DailyData>(() => true),
  });
}
