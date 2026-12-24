import { keepPreviousData, queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { resolveWeek, validateSearch, type DashboardSearch } from "@/lib/search";
import { todayParis } from "@/lib/time";
import type { PatternsData } from "@/lib/types/patterns";
import { getPatterns } from "@/server/patterns";
import { live } from "./live";

type PatternsSearch = Pick<DashboardSearch, "pmode" | "week" | "cmp" | "measure">;

const fetchPatterns = createServerFn({ method: "GET" })
  .validator((raw: PatternsSearch): PatternsSearch => validateSearch({ ...raw }))
  .handler(({ data }) => {
    const week = resolveWeek(data.week, todayParis());
    return getPatterns(env.DB, data.pmode ?? "week", week, data.cmp ?? "12w", data.measure ?? "brews");
  });

export function patternsQuery(search: PatternsSearch) {
  const pmode = search.pmode ?? "week";
  // The averaged modes have neither a selected week nor a comparison.
  const { measure } = search;
  const { week, cmp } = pmode === "week" ? search : {};
  return queryOptions({
    queryKey: ["patterns", { pmode, week: week ?? null, cmp: cmp ?? "12w", measure: measure ?? "brews" }],
    queryFn: ({ signal }) => fetchPatterns({ data: { pmode, week, cmp, measure }, signal }),
    placeholderData: keepPreviousData,
    ...live<PatternsData>((data) => pmode === "week" && (week === undefined || (data !== undefined && data.elapsed !== null))),
  });
}
