import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import type { PaceData } from "@/lib/pace";
import { isDate, startOfWeek } from "@/lib/time";
import { getPace } from "@/server/pace";
import { live } from "./live";

interface PaceInput {
  week?: string;
}

const fetchPace = createServerFn({ method: "GET" })
  .validator((raw: PaceInput): PaceInput => {
    const week = raw?.week;
    return typeof week === "string" && isDate(week) ? { week: startOfWeek(week) } : {};
  })
  .handler(({ data }) => getPace(env.DB, data.week));

/** The week starting on Monday `week`, or undefined for the current one, and the weeks it is compared with. */
export function paceQuery(week?: string) {
  return queryOptions({
    queryKey: ["pace", { week: week ?? null }],
    queryFn: ({ signal }) => fetchPace({ data: { week }, signal }),
    ...live<PaceData>(() => week === undefined),
  });
}
